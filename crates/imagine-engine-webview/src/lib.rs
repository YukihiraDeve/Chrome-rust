//! Moteur WebView hybride (Option C) basé sur `wry` en mode `build_as_child`.

pub mod adblock;
pub mod extensions;
pub mod favicon;
pub mod find;
pub mod ipc;
pub mod macos_ram;
#[cfg(target_os = "macos")]
#[path = "webextensions_macos.rs"]
mod native_extensions;
#[cfg(target_os = "windows")]
#[path = "webextensions_windows.rs"]
mod native_extensions;
#[cfg(any(target_os = "windows", test))]
mod profile_fallback;

pub fn webextension_support() -> Result<(), String> {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    return native_extensions::support();
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    Err("WebExtensions indisponibles sur cette plateforme.".into())
}

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crossbeam_channel::Sender;
use imagine_core::extensions::InstalledExtension;
use imagine_core::{AppSettings, EngineKind, FontSizeSetting, SafeBrowsingMode, TabId};
use imagine_engine::{
    Composition, EngineError, EngineEvent, EngineResult, NavRequest, PipAction, ReaderDocument,
    Rect, TabRenderer, ThrottleOutcome,
};
#[cfg(any(target_os = "macos", target_os = "windows"))]
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use wry::dpi::{LogicalPosition, LogicalSize};
#[cfg(target_os = "windows")]
use wry::{MemoryUsageLevel, WebViewBuilderExtWindows, WebViewExtWindows};
use wry::{NewWindowResponse, PageLoadEvent, WebContext, WebView, WebViewBuilder};

pub use adblock::{build_init_script, is_blocked_tracker_url, is_subframe_or_noise_url};
pub use favicon::build_favicon_script;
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
const WINDOWS_BROWSER_ARGS: &str =
    "--disable-features=msWebOOUI,msPdfOOUI,BackForwardCache,SpareRendererForSitePerProcess";

#[cfg(any(target_os = "macos", target_os = "windows", test))]
const PIP_CORNER_RADIUS: f64 = 12.0;

#[cfg(any(target_os = "windows", test))]
fn pip_region_diameter(width: i32, height: i32, scale: f64) -> i32 {
    ((2.0 * PIP_CORNER_RADIUS * scale).round() as i32).clamp(0, width.min(height).max(0))
}

#[cfg(any(target_os = "windows", test))]
fn should_apply_windows_child_pip_region(floating: bool, detached: bool) -> bool {
    floating && !detached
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

// Lors d'un changement d'écran, la vue enfant peut encore avoir l'ancien DPI.
// En plein écran, la taille du client parent est déjà en pixels physiques.
#[cfg(any(target_os = "windows", test))]
fn fullscreen_rect(size: wry::dpi::PhysicalSize<u32>) -> wry::Rect {
    wry::Rect {
        position: wry::dpi::PhysicalPosition::new(0, 0).into(),
        size: size.into(),
    }
}

// Convertir les bords avec le DPI du parent, y compris au retour du plein
// écran. Deux panneaux adjacents partagent ainsi le même bord arrondi.
#[cfg(any(target_os = "windows", test))]
fn physical_pane_rect(bounds: Rect, scale: f64) -> wry::Rect {
    let px = |value: f32| (f64::from(value) * scale).round() as i32;
    let x = px(bounds.x);
    let y = px(bounds.y);
    let width = px(bounds.x + bounds.width).saturating_sub(x).max(1) as u32;
    let height = px(bounds.y + bounds.height).saturating_sub(y).max(1) as u32;
    wry::Rect {
        position: wry::dpi::PhysicalPosition::new(x, y).into(),
        size: wry::dpi::PhysicalSize::new(width, height).into(),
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
    #[cfg(target_os = "windows")]
    private_context: WebContext,
    /// Profil normal de secours, séparé et sans extensions : utilisé quand celles du profil
    /// normal ne peuvent pas être vérifiées (voir `profile_fallback`).
    #[cfg(target_os = "windows")]
    fallback_context: WebContext,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    webextensions: native_extensions::Runtime,
    downloads_dir: PathBuf,
}

/// Profil WebView d'un onglet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TabProfile {
    Normal,
    Private,
    #[cfg(target_os = "windows")]
    Fallback,
}

/// Paramètres communs aux constructions d'un même onglet (profil normal puis de secours).
#[derive(Clone, Copy)]
struct TabRequest<'a> {
    tab: TabId,
    window: &'a winit::window::Window,
    initial_url: &'a str,
    bounds: Rect,
    settings: &'a AppSettings,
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
            #[cfg(target_os = "windows")]
            private_context: WebContext::new(Some(data_dir.with_file_name("webview-private"))),
            #[cfg(target_os = "windows")]
            fallback_context: WebContext::new(Some(data_dir.with_file_name("webview-fallback"))),
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            webextensions: Default::default(),
            context: WebContext::new(Some(data_dir)),
            downloads_dir: std::env::temp_dir(),
        }
    }

    pub fn set_webextensions(
        &mut self,
        packages: &[(imagine_core::webextensions::WebExtension, PathBuf)],
    ) -> Result<(), String> {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        return self.webextensions.set(packages);
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        if packages.is_empty() {
            Ok(())
        } else {
            webextension_support()
        }
    }

    pub fn take_webextension_error(&mut self) -> Option<String> {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        return self.webextensions.take_error();
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        None
    }

    #[cfg(target_os = "macos")]
    pub fn clear_browsing_data(&self) -> EngineResult<()> {
        use block2::RcBlock;
        use objc2::MainThreadMarker;
        use objc2_foundation::NSDate;
        use objc2_web_kit::WKWebsiteDataStore;

        let mtm =
            MainThreadMarker::new().ok_or_else(|| other("WebKit exige le thread principal"))?;
        // SAFETY: Le magasin persistant et les objets de la requête restent valides durant l'appel.
        unsafe {
            WKWebsiteDataStore::defaultDataStore(mtm)
                .removeDataOfTypes_modifiedSince_completionHandler(
                    &WKWebsiteDataStore::allWebsiteDataTypes(mtm),
                    &NSDate::distantPast(),
                    &RcBlock::new(|| {}),
                );
        }
        Ok(())
    }

    #[cfg(target_os = "windows")]
    pub fn temporary_profile_view(
        &mut self,
        window: &winit::window::Window,
    ) -> EngineResult<WebView> {
        let builder = WebViewBuilder::new_with_web_context(&mut self.context)
            .with_additional_browser_args(WINDOWS_BROWSER_ARGS)
            .with_visible(false);
        let view = self
            .webextensions
            .configure(builder)
            .build_as_child(window)
            .map_err(other)?;
        // Vue cachée qui ne navigue jamais : la purge du profil normal reste possible et
        // visible même si ses extensions ne peuvent pas être vérifiées.
        if let Err(e) = self.webextensions.attach(&view) {
            self.webextensions
                .report(format!("Extensions WebView2 non vérifiées : {e}"));
        }
        Ok(view)
    }

    /// Vue cachée du profil de secours, pour en effacer aussi les données ;
    /// `None` si ce profil n'a jamais été créé (il n'est alors pas créé ici). Une erreur
    /// d'accès à son dossier est remontée plutôt que prise pour une absence.
    /// Ne concerne pas le profil normal.
    #[cfg(target_os = "windows")]
    pub fn temporary_fallback_profile_view(
        &mut self,
        window: &winit::window::Window,
    ) -> EngineResult<Option<WebView>> {
        let dir = self
            .fallback_context
            .data_directory()
            .ok_or_else(|| other("dossier du profil de secours WebView2 non défini"))?;
        let exists = dir.try_exists().map_err(|e| {
            other(format!(
                "profil de secours WebView2 inaccessible ({}) : {e}",
                dir.display()
            ))
        })?;
        if !exists {
            return Ok(None);
        }
        WebViewBuilder::new_with_web_context(&mut self.fallback_context)
            .with_additional_browser_args(WINDOWS_BROWSER_ARGS)
            .with_visible(false)
            .build_as_child(window)
            .map(Some)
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
        let request = TabRequest {
            tab,
            window,
            initial_url,
            bounds,
            settings,
        };
        if private {
            return self.build_tab(request, event_tx, TabProfile::Private);
        }
        #[cfg(target_os = "windows")]
        return self.open_normal_tab(request, event_tx);
        #[cfg(not(target_os = "windows"))]
        self.build_tab(request, event_tx, TabProfile::Normal)
    }

    /// Onglet normal WebView2 : profil normal si ses extensions sont vérifiées, sinon
    /// profil de secours (voir `profile_fallback`).
    #[cfg(target_os = "windows")]
    fn open_normal_tab(
        &mut self,
        request: TabRequest<'_>,
        event_tx: Sender<EngineEvent>,
    ) -> EngineResult<WebViewTabRenderer> {
        // Aucune navigation n'a lieu avant le retour : une vue normale dont les extensions
        // ne sont pas vérifiées est détruite intacte et remplacée par le profil de secours.
        let fallback_tx = event_tx.clone();
        let (view, error) = profile_fallback::open_with_fallback(
            self,
            |hub| hub.build_tab(request, event_tx, TabProfile::Normal),
            |hub, view| hub.webextensions.attach(&view.webview),
            |hub| hub.build_tab(request, fallback_tx, TabProfile::Fallback),
        )?;
        if let Some(error) = error {
            tracing::error!("extensions WebView2 non vérifiées, profil de secours : {error}");
            self.webextensions.report(format!(
                "Extensions WebView2 non vérifiées ({error}). Onglet ouvert dans le profil \
                 de secours, sans extensions ni données du profil normal ; navigation \
                 suspendue dans le profil normal jusqu'à une vérification réussie."
            ));
        }
        Ok(view)
    }

    fn build_tab(
        &mut self,
        request: TabRequest<'_>,
        event_tx: Sender<EngineEvent>,
        profile: TabProfile,
    ) -> EngineResult<WebViewTabRenderer> {
        let TabRequest {
            tab,
            window,
            initial_url,
            bounds,
            settings,
        } = request;
        let private = profile == TabProfile::Private;
        #[cfg(not(target_os = "windows"))]
        let url = normalize_url(initial_url)?;
        #[cfg(target_os = "windows")]
        normalize_url(initial_url)?;
        // Vues du profil normal : navigation et popups suspendues tant que ses extensions ne
        // sont pas vérifiées. Les vues privées et de secours n'ont jamais d'extensions.
        #[cfg(target_os = "windows")]
        let nav_trust = (profile == TabProfile::Normal).then(|| self.webextensions.trust());
        #[cfg(target_os = "windows")]
        let popup_trust = nav_trust.clone();
        let adblock_enabled = settings.adblock_enabled;
        let https_only = Rc::new(Cell::new(require_https(settings)));
        let nav_https_only = Rc::clone(&https_only);
        let popup_https_only = Rc::clone(&https_only);
        let pip_floating = Rc::new(Cell::new(false));
        let pip_ipc = Rc::clone(&pip_floating);
        let pip_load = Rc::clone(&pip_floating);
        // Aucun document tant que le moteur n'a pas validé un document principal : refus par défaut.
        let ipc_main_document = Rc::new(RefCell::new(None::<ipc::MainDocument>));
        let load_main_document = Rc::clone(&ipc_main_document);
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let native_main_document = Rc::clone(&ipc_main_document);

        let tx_ipc = event_tx.clone();
        // Remise d'un message déjà autorisé, commune au canal wry et aux canaux natifs.
        let dispatch_ipc = Rc::new(move |msg: IpcMessage| {
            if msg == IpcMessage::Pip(PipAction::Exit) {
                pip_ipc.set(false);
            }
            let _ = tx_ipc.send(msg.into_event(tab));
        });
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let native_dispatch = Rc::clone(&dispatch_ipc);
        let tx_title = event_tx.clone();
        let tx_load = event_tx.clone();
        let tx_nav = event_tx.clone();
        let tx_new = event_tx.clone();
        let tx_dl_start = event_tx.clone();
        let tx_dl_done = event_tx;
        let downloads_dir = self.downloads_dir.clone();

        #[cfg(target_os = "windows")]
        let context = match profile {
            TabProfile::Normal => &mut self.context,
            TabProfile::Private => &mut self.private_context,
            TabProfile::Fallback => &mut self.fallback_context,
        };
        #[cfg(not(target_os = "windows"))]
        let context = &mut self.context;
        let mut builder = WebViewBuilder::new_with_web_context(context)
            .with_incognito(private)
            .with_bounds(to_wry_rect(bounds))
            .with_focused(false)
            .with_autoplay(false)
            .with_devtools(true)
            .with_initialization_script_for_main_only(build_init_script(false), false)
            .with_initialization_script_for_main_only(
                document_preferences(settings.font_size, settings.do_not_track),
                true,
            )
            .with_initialization_script_for_main_only(favicon::build_favicon_script(), true)
            .with_ipc_handler(move |req| {
                let msg = authorize_ipc_request(&req, ipc_main_document.borrow().as_ref());
                if let Some(msg) = msg {
                    dispatch_ipc(msg);
                }
            })
            .with_document_title_changed_handler(move |title| {
                if !title.trim().is_empty() && title != "about:blank" {
                    let _ = tx_title.send(EngineEvent::TitleChanged { tab, title });
                }
            })
            .with_on_page_load_handler(move |ev, url| {
                // Événement du document principal uniquement (WKWebView : validation puis fin ;
                // WebView2 : ContentLoading puis NavigationCompleted) : document de référence natif.
                *load_main_document.borrow_mut() = ipc::MainDocument::from_native_url(&url);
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
                #[cfg(target_os = "windows")]
                if !profile_fallback::navigation_allowed(nav_trust.as_ref()) {
                    return false;
                }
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
                // Une popup native partagerait le profil normal et ses extensions non vérifiées :
                // elle est refusée, et une page web s'ouvre plutôt dans un nouvel onglet.
                #[cfg(target_os = "windows")]
                let allow_native = profile_fallback::navigation_allowed(popup_trust.as_ref());
                #[cfg(not(target_os = "windows"))]
                let allow_native = true;
                if allow_native && should_allow_popup(&url, features.size.is_some()) {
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

        // Une configuration WKWebView fournie à wry remplace son magasin privé.
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if profile == TabProfile::Normal {
            builder = self.webextensions.configure(builder);
        }
        let webview = builder.build_as_child(window).map_err(other)?;
        // Inscrit avant le premier chargement : le script de document le capture au démarrage.
        #[cfg(target_os = "macos")]
        let native_ipc = macos_ipc::MainFrameIpc::install(
            &webview,
            Box::new(move |url, main_frame, body| {
                let source = url
                    .filter(|url| !url.is_empty())
                    .map(|url| ipc::IpcSource { url, main_frame });
                let msg = ipc::authorize_ipc_message(
                    source,
                    native_main_document.borrow().as_ref(),
                    body,
                );
                if let Some(msg) = msg {
                    native_dispatch(msg);
                }
            }),
        );
        // Le canal wry abandonne les documents `file:` : leur canal natif est inscrit avant
        // toute navigation. Sans lui, la vue n'est pas livrée (comme si wry avait échoué).
        #[cfg(target_os = "windows")]
        let native_ipc = windows_ipc::MainDocumentIpc::install(
            &webview,
            Box::new(move |source, body| {
                let main = native_main_document.borrow();
                if let Some(msg) = authorize_webview2_native_ipc(source, main.as_ref(), body) {
                    native_dispatch(msg);
                }
            }),
        )
        .map_err(other)?;
        #[cfg(target_os = "macos")]
        let pending_navigation = if adblock_enabled {
            macos_ram::attach_content_blocker(&webview)
        } else {
            macos_ram::PendingNavigation::default()
        };
        let mut renderer = WebViewTabRenderer {
            #[cfg(target_os = "windows")]
            _native_ipc: native_ipc,
            webview,
            private,
            #[cfg(target_os = "windows")]
            fallback_profile: profile == TabProfile::Fallback,
            extension_sheet: false,
            https_only,
            font_size: settings.font_size,
            do_not_track: settings.do_not_track,
            #[cfg(target_os = "macos")]
            cookie_rules: Rc::new(Default::default()),
            bounds,
            bounds_dirty: false,
            #[cfg(target_os = "windows")]
            pane_pixels: None,
            visible: true,
            content_fullscreen: false,
            pip_floating,
            pip_detached: false,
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
            #[cfg(target_os = "macos")]
            _native_ipc: native_ipc,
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

const fn pip_set_detached_script(detached: bool) -> &'static str {
    if detached {
        "window.__imaginePip && window.__imaginePip.setDetached(true)"
    } else {
        "window.__imaginePip && window.__imaginePip.setDetached(false)"
    }
}

/// URL de document principal lue nativement, retenue seulement si elle peut remplacer l'URL
/// connue de l'onglet : jamais vide, `about:`/`data:`/`blob:`, bruit technique, illisible ou
/// d'un schéma que l'onglet ne saurait pas recharger.
pub fn restorable_document_url(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() || is_subframe_or_noise_url(raw) {
        return None;
    }
    let url = url::Url::parse(raw).ok()?;
    matches!(url.scheme(), "http" | "https" | "file").then(|| raw.to_owned())
}

fn secure_url(raw: &str) -> Option<String> {
    let mut url = url::Url::parse(raw).ok()?;
    if url.scheme() != "http" {
        return None;
    }
    match url.host()? {
        url::Host::Domain(host) if host == "localhost" || host.ends_with(".localhost") => {
            return None
        }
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
    format!(
        r#"(() => {{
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
    }})();"#,
        dnt = if do_not_track { "'1'" } else { "null" }
    )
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
                if enabled {
                    manager.addContentRuleList(rule)
                } else {
                    manager.removeContentRuleList(rule)
                }
            }
            return;
        }
        let Some(mtm) =
            MainThreadMarker::new().filter(|_| enabled && !self.compiling.replace(true))
        else {
            return;
        };
        let weak_rules = Rc::downgrade(self);
        let manager = Weak::from_retained(&manager);
        let callback = RcBlock::new(move |list: *mut WKContentRuleList, error: *mut NSError| {
            let (Some(rules), Some(manager)) = (weak_rules.upgrade(), manager.load()) else {
                return;
            };
            rules.compiling.set(false);
            // SAFETY: WebKit fournit la liste et l'erreur pour la durée du callback.
            unsafe {
                if let Some(rule) = Retained::retain(list) {
                    if rules.enabled.get() {
                        manager.addContentRuleList(&rule);
                    }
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

/// Raccord du gestionnaire IPC wry : la source est l'URI native de la requête, jamais le corps.
///
/// Limite de wry 0.58.2 : la requête est construite avec `http::Uri`, qui refuse
/// `file:///…`, `data:` et `blob:` ; ces messages sont abandonnés par wry avant ce point.
/// `about:blank` passe (lu comme une autorité). Les documents `file:` passent donc par un
/// canal natif : `macos_ipc` (identité du cadre) ou `windows_ipc` (document principal).
fn authorize_ipc_request(
    req: &wry::http::Request<String>,
    main_document: Option<&ipc::MainDocument>,
) -> Option<IpcMessage> {
    authorize_wry_ipc(req, main_document, cfg!(target_os = "windows"))
}

/// `webview2` : sous WebView2, `CoreWebView2.WebMessageReceived` ne reçoit que le document
/// principal (wry n'écoute pas `CoreWebView2Frame`) et `Source` est son URI ; sous WKWebView,
/// wry ne transmet que `frameInfo.request.URL` de n'importe quel cadre.
fn authorize_wry_ipc(
    req: &wry::http::Request<String>,
    main_document: Option<&ipc::MainDocument>,
    webview2: bool,
) -> Option<IpcMessage> {
    // `file://hôte/…` franchit `http::Uri` : sous WebView2, tout document `file:` appartient
    // au seul canal natif, sans double livraison.
    if webview2
        && req
            .uri()
            .scheme_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("file"))
    {
        return None;
    }
    let source = req.uri().to_string();
    let source = Some(source.as_str())
        .filter(|s| !s.is_empty())
        .map(|url| ipc::IpcSource {
            url,
            main_frame: webview2,
        });
    ipc::authorize_ipc_message(source, main_document, req.body())
}

/// Canal natif WebView2 (`windows_ipc`) : `source` est `WebMessageReceivedEventArgs.Source`
/// du `CoreWebView2`, réservé au document principal. Il ne traite que les documents `file:`
/// (perdus par wry) ; toute autre source appartient au canal wry et est ignorée ici.
#[cfg(any(target_os = "windows", test))]
fn authorize_webview2_native_ipc(
    source: &str,
    main_document: Option<&ipc::MainDocument>,
    body: &str,
) -> Option<IpcMessage> {
    ipc::native_file_document(source)?;
    let source = ipc::IpcSource {
        url: source,
        main_frame: true,
    };
    ipc::authorize_ipc_message(Some(source), main_document, body)
}

/// Écoute native `CoreWebView2.WebMessageReceived` (document principal uniquement), retirée
/// à la destruction de l'onglet pour qu'aucun message tardif ne lui soit attribué.
#[cfg(target_os = "windows")]
mod windows_ipc {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2;
    use webview2_com::{take_pwstr, WebMessageReceivedEventHandler};
    use windows::core::PWSTR;
    use wry::WebViewExtWindows;

    /// `handler(source, body)` : `source` est l'URI native du document principal.
    pub(crate) type Handler = Box<dyn Fn(&str, &str)>;

    pub(crate) struct MainDocumentIpc {
        webview: ICoreWebView2,
        token: i64,
    }

    impl MainDocumentIpc {
        pub(crate) fn install(
            view: &wry::WebView,
            handler: Handler,
        ) -> windows::core::Result<Self> {
            let webview = view.webview();
            let mut token = 0;
            let events = WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let (mut source, mut body) = (PWSTR::null(), PWSTR::null());
                // SAFETY: arguments valides pendant le rappel ; chaînes libérées par take_pwstr.
                unsafe {
                    args.Source(&mut source)?;
                    let source = take_pwstr(source);
                    // Message non textuel : rien à transmettre.
                    if args.TryGetWebMessageAsString(&mut body).is_ok() {
                        handler(&source, &take_pwstr(body));
                    }
                }
                Ok(())
            }));
            // SAFETY: vue vivante, sur le thread propriétaire de son contrôleur.
            unsafe { webview.add_WebMessageReceived(&events, &mut token)? };
            Ok(Self { webview, token })
        }
    }

    impl Drop for MainDocumentIpc {
        fn drop(&mut self) {
            // SAFETY: jeton issu de l'inscription ; sans effet si la vue est déjà fermée.
            let _ = unsafe { self.webview.remove_WebMessageReceived(self.token) };
        }
    }
}

/// Nom du canal natif exposé au script : `window.webkit.messageHandlers.imagineMain`
/// (choisi par `adblock::BASE_SCRIPT` pour les seuls documents `file:` et `about:blank`).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) const NATIVE_IPC_HANDLER: &str = "imagineMain";

/// Canal IPC natif WKWebView pour les documents que wry ne sait pas décrire (`file:`) ou dont
/// il ne prouve pas le cadre (`about:blank`). Le script n'y choisit que le canal : l'URL et
/// l'identité du cadre viennent de `WKScriptMessage.frameInfo`, et le message n'est autorisé
/// que par `ipc::authorize_ipc_message`, comme sur le canal wry.
#[cfg(target_os = "macos")]
mod macos_ipc {
    use objc2::rc::{Retained, Weak};
    use objc2::runtime::{NSObject, ProtocolObject};
    use objc2::{define_class, msg_send, DeclaredClass, MainThreadMarker, MainThreadOnly};
    use objc2_foundation::{NSObjectProtocol, NSString};
    use objc2_web_kit::{
        WKScriptMessage, WKScriptMessageHandler, WKUserContentController, WKWebView,
    };
    use std::panic::AssertUnwindSafe;

    use super::NATIVE_IPC_HANDLER as HANDLER_NAME;

    type Handler = Box<dyn Fn(Option<&str>, bool, &str)>;

    pub(crate) struct Ivars {
        /// Vue propriétaire : un message d'une autre vue partageant le contrôleur (popup)
        /// n'est jamais attribué à son cadre principal.
        webview: Weak<WKWebView>,
        handler: Handler,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[ivars = Ivars]
        pub(crate) struct MainFrameMessageHandler;

        unsafe impl NSObjectProtocol for MainFrameMessageHandler {}

        unsafe impl WKScriptMessageHandler for MainFrameMessageHandler {
            #[unsafe(method(userContentController:didReceiveScriptMessage:))]
            fn did_receive(
                &self,
                _controller: &WKUserContentController,
                message: &WKScriptMessage,
            ) {
                let ivars = self.ivars();
                // SAFETY: Objets WebKit fournis par le rappel, lus sur le thread principal.
                unsafe {
                    let Ok(body) = message.body().downcast::<NSString>() else {
                        return;
                    };
                    let frame = message.frameInfo();
                    // `WKScriptMessage.webView` (macOS 10.10+) désigne la vue du cadre émetteur.
                    let is_owner = matches!(
                        (ivars.webview.load(), message.webView()),
                        (Some(owner), Some(view)) if Retained::as_ptr(&owner) == Retained::as_ptr(&view)
                    );
                    let main_frame = frame.isMainFrame() && is_owner;
                    // Après `history.pushState`/`replaceState`, `WKFrameInfo.request.URL` reste
                    // figé sur la requête initiale alors que `WKWebView.URL` suit le document.
                    let raw_url = if main_frame {
                        ivars
                            .webview
                            .load()
                            .and_then(|owner| owner.URL())
                            .or_else(|| frame.request().URL())
                    } else {
                        frame.request().URL()
                    };
                    let url = raw_url
                        .and_then(|url| url.absoluteString())
                        .map(|url| url.to_string());
                    (ivars.handler)(url.as_deref(), main_frame, &body.to_string());
                }
            }
        }
    );

    /// Inscription du canal natif ; le retirer à la destruction évite qu'un message tardif
    /// soit attribué à un onglet fermé.
    pub(crate) struct MainFrameIpc {
        controller: Retained<WKUserContentController>,
        _handler: Retained<MainFrameMessageHandler>,
    }

    impl MainFrameIpc {
        /// `handler(url, main_frame, body)` : `url` du cadre émetteur selon WebKit,
        /// `main_frame` vrai seulement pour le cadre principal de `webview`.
        pub(crate) fn install(webview: &wry::WebView, handler: Handler) -> Option<Self> {
            use wry::WebViewExtMacOS;
            let mtm = MainThreadMarker::new()?;
            let native = webview.webview().into_super();
            let controller = webview.manager();
            let this = mtm.alloc::<MainFrameMessageHandler>().set_ivars(Ivars {
                webview: Weak::from_retained(&native),
                handler,
            });
            // SAFETY: Initialisation NSObject standard sur le thread principal.
            let this: Retained<MainFrameMessageHandler> = unsafe { msg_send![super(this), init] };
            let name = NSString::from_str(HANDLER_NAME);
            // SAFETY: Contrôleur propre à l'onglet ; WebKit lève une exception si le nom existe.
            let added = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                controller.addScriptMessageHandler_name(ProtocolObject::from_ref(&*this), &name);
            }));
            if added.is_err() {
                tracing::warn!("canal IPC natif indisponible : gestionnaire déjà inscrit");
                return None;
            }
            Some(Self {
                controller,
                _handler: this,
            })
        }
    }

    impl Drop for MainFrameIpc {
        fn drop(&mut self) {
            // SAFETY: Retrait par nom sur le contrôleur retenu, thread principal.
            unsafe {
                self.controller
                    .removeScriptMessageHandlerForName(&NSString::from_str(HANDLER_NAME))
            };
        }
    }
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
    /// Canal IPC natif WebView2 des documents `file:` : déclaré en premier pour être retiré
    /// avant la fermeture de la vue.
    #[cfg(target_os = "windows")]
    _native_ipc: windows_ipc::MainDocumentIpc,
    webview: WebView,
    private: bool,
    /// Vue du profil de secours WebView2 (séparé, sans extensions).
    #[cfg(target_os = "windows")]
    fallback_profile: bool,
    /// Une feuille de masquage d'extension a été posée sur le document courant.
    extension_sheet: bool,
    https_only: Rc<Cell<bool>>,
    font_size: FontSizeSetting,
    do_not_track: bool,
    #[cfg(target_os = "macos")]
    cookie_rules: Rc<CookieRules>,
    bounds: Rect,
    bounds_dirty: bool,
    #[cfg(target_os = "windows")]
    pane_pixels: Option<wry::Rect>,
    visible: bool,
    content_fullscreen: bool,
    pip_floating: Rc<Cell<bool>>,
    pip_detached: bool,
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
    /// Canal IPC natif du cadre principal (documents `file:` et `about:blank`), retiré à la
    /// destruction de l'onglet.
    #[cfg(target_os = "macos")]
    _native_ipc: Option<macos_ipc::MainFrameIpc>,
}

impl WebViewTabRenderer {
    pub fn apply_preferences(&mut self, settings: &AppSettings) {
        self.https_only.set(require_https(settings));
        let changed =
            self.font_size != settings.font_size || self.do_not_track != settings.do_not_track;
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
                self.webview
                    .webview()
                    .configuration()
                    .preferences()
                    .setFraudulentWebsiteWarningEnabled(
                        settings.safe_browsing != SafeBrowsingMode::Off,
                    );
            }
            self.cookie_rules
                .apply(&self.webview, settings.block_third_party_cookies);
        }
    }

    /// Navigation privée, et elle seule (le profil de secours WebView2 n'est pas privé).
    pub fn is_private(&self) -> bool {
        self.private
    }

    /// Vue du profil normal : seule à recevoir les extensions et la seule dont les données
    /// sont celles du profil normal. Faux en navigation privée et dans le profil de secours.
    pub fn uses_main_profile(&self) -> bool {
        !self.private && !self.uses_fallback_profile()
    }

    /// Vue du profil de secours WebView2 : persistant, séparé et sans extensions.
    /// Toujours faux hors de Windows.
    pub fn uses_fallback_profile(&self) -> bool {
        #[cfg(target_os = "windows")]
        return self.fallback_profile;
        #[cfg(not(target_os = "windows"))]
        false
    }

    pub fn native_view(&self) -> &WebView {
        &self.webview
    }

    /// URL du document principal selon le moteur (WKWebView `URL`, WebView2 `Source`), à jour
    /// après `pushState`/`replaceState` et les fragments, contrairement aux événements de
    /// navigation. Lecture d'une propriété native, sans aller-retour vers la page ni confiance
    /// dans un message du script. `None` si illisible, vide ou transitoire (`about:blank`…).
    pub fn document_url(&self) -> Option<String> {
        self.webview
            .url()
            .ok()
            .as_deref()
            .and_then(restorable_document_url)
    }

    pub fn is_throttled(&self) -> bool {
        self.throttled
    }

    pub fn set_content_fullscreen(&mut self, active: bool) {
        if self.content_fullscreen == active {
            return;
        }
        self.content_fullscreen = active;
        #[cfg(target_os = "windows")]
        {
            self.pane_pixels = None;
            // À la sortie, le rectangle logique en cache peut être identique
            // à celui d'avant le plein écran, mais la vue a changé de taille.
            self.bounds_dirty = true;
        }
        #[cfg(target_os = "macos")]
        if !active && self.reattach_view.is_none() {
            self.bounds_dirty = true;
            let _ = self.set_bounds(self.bounds);
        }
    }

    pub fn is_content_fullscreen(&self) -> bool {
        self.content_fullscreen
    }

    pub fn set_pip_detached(&mut self, detached: bool) {
        if self.pip_detached == detached {
            return;
        }
        self.pip_detached = detached;
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        self.sync_native_pip_mask(self.pip_floating.get());
        let _ = self.eval(pip_set_detached_script(detached));
    }

    /// Sous Windows, le parent détermine les pixels, même si le DPI enfant est en retard.
    pub fn set_pane_bounds(
        &mut self,
        bounds: Rect,
        window: &winit::window::Window,
    ) -> EngineResult<()> {
        #[cfg(target_os = "windows")]
        {
            let pixels = if self.content_fullscreen {
                let size = window.inner_size();
                if size.width == 0 || size.height == 0 {
                    return Ok(());
                }
                fullscreen_rect(size)
            } else {
                physical_pane_rect(bounds, window.scale_factor())
            };
            if self.bounds_dirty || self.pane_pixels != Some(pixels) {
                self.webview.set_bounds(pixels).map_err(other)?;
                self.pane_pixels = Some(pixels);
                self.bounds_dirty = false;
            }
            self.bounds = bounds;
            if self.pip_floating.get() {
                self.sync_native_pip_mask(true);
            }
            Ok(())
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = window;
            self.set_bounds(bounds)
        }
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

    /// Applique (ou retire) le masquage par site des extensions sur le document courant.
    ///
    /// Sans effet en navigation privée, hors HTTPS exact ou si rien n'est activé, et sans coût
    /// tant qu'aucune feuille n'a été posée. À rappeler après chaque chargement et chaque
    /// modification des extensions : aucun script permanent n'est enregistré.
    pub fn apply_extensions(&mut self, items: &[InstalledExtension]) -> EngineResult<()> {
        if self.private {
            return Ok(());
        }
        let target = if items.iter().any(|item| item.enabled) {
            self.webview
                .url()
                .ok()
                .and_then(|url| extensions::exact_https_origin(&url))
                .map(|origin| {
                    let selectors = extensions::hide_selectors_for(items, &origin);
                    (origin, selectors)
                })
                .filter(|(_, selectors)| !selectors.is_empty())
        } else {
            None
        };
        match target {
            Some((origin, selectors)) => {
                self.eval(&extensions::build_hide_script(&origin, &selectors))?;
                self.extension_sheet = true;
            }
            None if self.extension_sheet => {
                self.eval(&extensions::build_clear_script())?;
                self.extension_sheet = false;
            }
            None => {}
        }
        Ok(())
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
                self.saved_masks_to_bounds
                    .get_or_insert_with(|| layer.masksToBounds());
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
            if !should_apply_windows_child_pip_region(floating, self.pip_detached) {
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
            return self
                .webview
                .load_url_with_headers(url, headers)
                .map_err(other);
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
        #[cfg(target_os = "windows")]
        if self.pane_pixels.take().is_some() {
            self.bounds_dirty = true;
        }
        if self.bounds_dirty || bounds != self.bounds {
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
                if parent
                    .subviews()
                    .lastObject()
                    .is_some_and(|last| std::ptr::eq(&*last, view))
                {
                    return;
                }
                parent.addSubview_positioned_relativeTo(view, NSWindowOrderingMode::Above, None);
            }
        }
        #[cfg(target_os = "windows")]
        {
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                GetWindow, SetWindowPos, GW_HWNDPREV, HWND_TOP, SWP_NOACTIVATE, SWP_NOMOVE,
                SWP_NOSIZE,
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
            Ok(()) => {
                self.pip_floating.set(floating);
                if floating {
                    let _ = self.eval(pip_set_detached_script(self.pip_detached));
                }
            }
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
        self.pip_detached = false;
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        self.sync_native_pip_mask(false);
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
        self.eval(&format!(
            "window.__imagineReplaceSpellWord?.({replacement});"
        ))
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

    fn ipc_request(source: &str, body: &str) -> wry::http::Request<String> {
        wry::http::Request::builder()
            .uri(source)
            .body(body.to_string())
            .unwrap()
    }

    #[test]
    fn ipc_handler_trusts_the_native_request_uri_not_the_message() {
        let creds = r#"{"type":"credentials","origin":"https://bank.example","username":"a","password":"b"}"#;
        let shortcut = r#"{"type":"shortcut","key":"t","meta":true}"#;
        // Origine relevée comme le fait le gestionnaire de chargement du document principal.
        let main = ipc::MainDocument::from_native_url("https://Bank.example/home");
        let main = main.as_ref();
        let accepted =
            authorize_ipc_request(&ipc_request("https://bank.example/login", creds), main);
        assert!(
            matches!(accepted, Some(IpcMessage::Credentials { ref origin, .. }) if origin == "https://bank.example")
        );
        assert!(
            authorize_ipc_request(&ipc_request("https://bank.example/", shortcut), main).is_some()
        );
        for source in [
            "https://ads.example/frame",
            "http://bank.example/",
            "https://bank.example:444/",
        ] {
            assert_eq!(
                authorize_ipc_request(&ipc_request(source, creds), main),
                None,
                "{source}"
            );
            assert_eq!(
                authorize_ipc_request(&ipc_request(source, shortcut), main),
                None,
                "{source}"
            );
        }
        // Aucun document principal validé : refus par défaut.
        assert_eq!(
            authorize_ipc_request(&ipc_request("https://bank.example/", shortcut), None),
            None
        );
        // Requête sans URI exploitable (URI par défaut « / ») : refus.
        let bare = wry::http::Request::new(shortcut.to_string());
        assert_eq!(authorize_ipc_request(&bare, main), None);
        // Signal non sensible : comportement inchangé.
        let audio = ipc_request(
            "https://ads.example/",
            r#"{"type":"audio","playing":false}"#,
        );
        assert_eq!(
            authorize_ipc_request(&audio, None),
            Some(IpcMessage::Audio { playing: false })
        );
    }

    /// Ce que wry 0.58.2 construit réellement à partir de l'URL native (même `http::Uri`) :
    /// les documents `file:///` n'atteignent jamais le gestionnaire wry, d'où les canaux natifs.
    #[test]
    fn wry_request_uri_drops_file_documents_and_keeps_about_blank_as_a_sentinel() {
        let build = |url: &str| wry::http::Request::builder().uri(url).body(String::new());
        for lost in [
            "file:///tmp/a.html",
            "file:///Users/x/My%20Doc.html#s",
            "file:///C:/x/a.html",
            "data:text/html,x",
        ] {
            assert!(build(lost).is_err(), "{lost}");
        }
        let blank = build("about:blank").unwrap();
        assert_eq!(blank.uri().to_string(), "about:blank");
        assert_eq!(blank.uri().scheme_str(), None);
        // La forme « file://localhost/… » passe, mais WebKit et WebView2 la normalisent en « file:///… ».
        assert_eq!(
            build("file://localhost/tmp/a.html")
                .unwrap()
                .uri()
                .to_string(),
            "file://localhost/tmp/a.html"
        );
    }

    #[test]
    fn wry_about_blank_request_is_trusted_only_where_the_engine_proves_the_main_frame() {
        let blank = ipc::MainDocument::from_native_url("about:blank");
        let shortcut = r#"{"type":"shortcut","key":"w","meta":true}"#;
        let pip = r#"{"type":"pip","action":"close"}"#;
        let menu = r#"{"type":"contextmenu","x":3,"y":4}"#;
        for body in [shortcut, pip, menu] {
            let accepted = authorize_ipc_request(&ipc_request("about:blank", body), blank.as_ref());
            // WebView2 : document principal uniquement ; WKWebView via wry : cadre inconnu.
            assert_eq!(accepted.is_some(), cfg!(target_os = "windows"), "{body}");
            // Jamais de privilège pour une sentinelle d'origine nulle ou une page http(s).
            for source in ["null", "about:srcdoc"] {
                assert_eq!(
                    authorize_ipc_request(&ipc_request(source, body), blank.as_ref()),
                    None,
                    "{source}"
                );
            }
            let bank = ipc::MainDocument::from_native_url("https://bank.example/");
            assert_eq!(
                authorize_ipc_request(&ipc_request("about:blank", body), bank.as_ref()),
                None
            );
        }
        let creds = r#"{"type":"credentials","origin":"null","username":"a","password":"b"}"#;
        assert_eq!(
            authorize_ipc_request(&ipc_request("about:blank", creds), blank.as_ref()),
            None
        );
    }

    /// WebView2 : chaque message est livré par un seul canal, choisi par la `Source` native.
    #[test]
    fn webview2_delivers_each_message_through_exactly_one_channel() {
        let shortcut = r#"{"type":"shortcut","key":"t","meta":true}"#;
        for (source, native_owner) in [
            ("https://bank.example/", false),
            ("about:blank", false),
            ("file:///C:/Users/x/My%20Doc.html", true),
            ("file://localhost/C:/x/a.html", true),
            ("file://server/share/a.html", true),
            ("data:text/html,x", false),
        ] {
            let main = ipc::MainDocument::from_native_url(source);
            let wry = wry::http::Request::builder()
                .uri(source)
                .body(shortcut.to_string())
                .ok()
                .and_then(|req| authorize_wry_ipc(&req, main.as_ref(), true));
            let native = authorize_webview2_native_ipc(source, main.as_ref(), shortcut);
            assert_eq!(native.is_some(), native_owner, "{source}");
            assert!(
                !(wry.is_some() && native.is_some()),
                "double livraison : {source}"
            );
            let expected = !source.starts_with("data:");
            assert_eq!(wry.is_some() || native.is_some(), expected, "{source}");
        }
        // Le filtre `file:` du canal wry est propre à WebView2 : WKWebView est inchangé.
        let unc = ipc_request(
            "file://server/share/a.html",
            r#"{"type":"audio","playing":true}"#,
        );
        assert!(authorize_wry_ipc(&unc, None, true).is_none());
        assert!(authorize_wry_ipc(&unc, None, false).is_some());
    }

    #[test]
    fn webview2_native_file_channel_trusts_the_native_source_never_the_body() {
        let doc = "file:///C:/docs/a.html";
        let main = ipc::MainDocument::from_native_url(&format!("{doc}#top"));
        let shortcut = r#"{"type":"shortcut","key":"w","meta":true}"#;
        let pip = r#"{"type":"pip","action":"close"}"#;
        for body in [shortcut, pip, r#"{"type":"contextmenu","x":3,"y":4}"#] {
            assert!(
                authorize_webview2_native_ipc(&format!("{doc}#s"), main.as_ref(), body).is_some(),
                "{body}"
            );
            // Autre document local, document principal inconnu ou http(s) : refus.
            assert_eq!(
                authorize_webview2_native_ipc("file:///C:/docs/b.html", main.as_ref(), body),
                None
            );
            assert_eq!(authorize_webview2_native_ipc(doc, None, body), None);
            let bank = ipc::MainDocument::from_native_url("https://bank.example/");
            assert_eq!(
                authorize_webview2_native_ipc(doc, bank.as_ref(), body),
                None
            );
        }
        // Le canal natif ignore toute source que wry livre déjà, même avec un corps valide.
        let blank = ipc::MainDocument::from_native_url("about:blank");
        assert_eq!(
            authorize_webview2_native_ipc("about:blank", blank.as_ref(), shortcut),
            None
        );
        let bank = ipc::MainDocument::from_native_url("https://bank.example/");
        assert_eq!(
            authorize_webview2_native_ipc("https://bank.example/", bank.as_ref(), shortcut),
            None
        );
        // Jamais d'identifiants depuis un document local, quelle que soit l'origine déclarée.
        let creds = r#"{"type":"credentials","origin":"file://","username":"a","password":"b"}"#;
        assert_eq!(
            authorize_webview2_native_ipc(doc, main.as_ref(), creds),
            None
        );
        // Signal non sensible : livré comme sur le canal wry.
        let audio = r#"{"type":"audio","playing":true}"#;
        assert_eq!(
            authorize_webview2_native_ipc(doc, None, audio),
            Some(IpcMessage::Audio { playing: true })
        );
    }

    #[test]
    fn favicon_ipc_channels_enforce_main_frame_and_avoid_double_delivery() {
        let null_favicon = r#"{"type":"favicon","rgba":null}"#;
        let bank = ipc::MainDocument::from_native_url("https://bank.example/home");
        let req = ipc_request("https://bank.example/app?tab=1", null_favicon);

        // WebView2 (wry = CoreWebView2, document principal uniquement) : accepté avec URL native.
        assert_eq!(
            authorize_wry_ipc(&req, bank.as_ref(), true),
            Some(IpcMessage::Favicon {
                url: "https://bank.example/app?tab=1".into(),
                rgba: None,
            })
        );
        // WKWebView via wry (cadre inconnu) : refusé, obligeant le passage par `imagineMain`.
        assert_eq!(authorize_wry_ipc(&req, bank.as_ref(), false), None);

        // Canal natif WebView2 (`file:` uniquement) : refuse HTTP(S) et `file:`, aucune double livraison.
        assert_eq!(
            authorize_webview2_native_ipc("https://bank.example/app", bank.as_ref(), null_favicon),
            None
        );
        let local = "file:///C:/docs/a.html";
        let local_main = ipc::MainDocument::from_native_url(local);
        assert_eq!(
            authorize_webview2_native_ipc(local, local_main.as_ref(), null_favicon),
            None
        );

        // Cross-origin ou sans document principal validé : refus même sous WebView2.
        let cross = ipc_request("https://evil.example/", null_favicon);
        assert_eq!(authorize_wry_ipc(&cross, bank.as_ref(), true), None);
        assert_eq!(authorize_wry_ipc(&req, None, true), None);
        let blank = ipc::MainDocument::from_native_url("about:blank");
        assert_eq!(
            authorize_wry_ipc(
                &ipc_request("about:blank", null_favicon),
                blank.as_ref(),
                true
            ),
            None
        );
    }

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
    fn native_document_url_keeps_full_route_and_rejects_transient_reads() {
        // Route SPA complète : chemin, requête et fragment conservés tels quels.
        assert_eq!(
            restorable_document_url(" https://site.test/dossier/42?vue=detail#section ").as_deref(),
            Some("https://site.test/dossier/42?vue=detail#section")
        );
        assert_eq!(
            restorable_document_url("file:///tmp/page.html").as_deref(),
            Some("file:///tmp/page.html")
        );
        // Lecture vide, transitoire ou technique : l'URL connue de l'onglet doit rester.
        for raw in [
            "",
            "   ",
            "about:blank",
            "about:srcdoc",
            "data:text/html,x",
            "blob:https://site.test/0b1c",
            "javascript:void(0)",
            "pas une url",
            "imagine://reglages",
            "https://securepubads.g.doubleclick.net/x",
        ] {
            assert_eq!(restorable_document_url(raw), None, "{raw:?}");
        }
    }

    #[test]
    fn https_upgrade_handles_web_urls_and_preserves_local_development() {
        assert_eq!(
            secure_url("http://example.org/a?b=c#d").as_deref(),
            Some("https://example.org/a?b=c#d")
        );
        assert_eq!(
            secure_url("http://example.org:8080/a").as_deref(),
            Some("https://example.org:8080/a")
        );
        for url in [
            "https://example.org",
            "http://localhost:3000",
            "http://127.0.0.1",
            "http://[::1]:8080",
            "about:blank",
            "data:text/plain,bonjour",
        ] {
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
    fn fullscreen_uses_client_pixels_even_when_child_dpi_lags() {
        use wry::dpi::{PhysicalPosition, PhysicalSize};
        for (width, height, scale, child_scale) in [
            (1919, 1079, 1.25, 1.0),
            (2561, 1441, 1.5, 1.25),
            (3840, 2160, 1.75, 2.0),
        ] {
            let client = PhysicalSize::new(width, height);
            let logical = Rect {
                width: (f64::from(width) / scale) as f32,
                height: (f64::from(height) / scale) as f32,
                ..Rect::default()
            };
            assert_ne!(
                to_wry_rect(logical).size.to_physical::<u32>(child_scale),
                client
            );
            let full = fullscreen_rect(client);
            assert_eq!(full.size.to_physical::<u32>(child_scale), client);
            assert_eq!(
                full.position.to_physical::<i32>(child_scale),
                PhysicalPosition::new(0, 0)
            );
        }
    }

    #[test]
    fn restored_panes_follow_parent_dpi_and_share_rounded_edges() {
        use wry::dpi::{PhysicalPosition, PhysicalSize};
        let left = Rect {
            x: 0.0,
            y: 61.0,
            width: 501.25,
            height: 600.0,
        };
        let right = Rect {
            x: left.width,
            ..left
        };
        for scale in [1.25, 1.5, 1.75] {
            let l = physical_pane_rect(left, scale);
            let r = physical_pane_rect(right, scale);
            let edge = (501.25_f64 * scale).round() as i32;
            assert_eq!(
                l.size.to_physical::<u32>(1.0),
                PhysicalSize::new(edge as u32, (600.0 * scale) as u32)
            );
            assert_eq!(
                r.position.to_physical::<i32>(1.0),
                PhysicalPosition::new(edge, (61.0 * scale).round() as i32)
            );
            assert_eq!(
                edge as u32 + r.size.to_physical::<u32>(1.0).width,
                (1002.5 * scale).round() as u32
            );
        }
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

    #[test]
    fn pip_detached_script_matches_bridge_contract() {
        assert_eq!(
            pip_set_detached_script(true),
            "window.__imaginePip && window.__imaginePip.setDetached(true)"
        );
        assert_eq!(
            pip_set_detached_script(false),
            "window.__imaginePip && window.__imaginePip.setDetached(false)"
        );
    }

    #[test]
    fn windows_child_pip_region_applies_only_when_floating_and_inline() {
        assert!(should_apply_windows_child_pip_region(true, false));
        assert!(!should_apply_windows_child_pip_region(true, true));
        assert!(!should_apply_windows_child_pip_region(false, false));
        assert!(!should_apply_windows_child_pip_region(false, true));
    }
}
