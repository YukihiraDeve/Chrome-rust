//! Boucle winit, rendu GPU, overlay Omnibox, actions UI et raccourcis.

use std::sync::Arc;
use std::time::{Duration, Instant};

use imagine_core::{
    Bookmark, DetectedBrowser, DownloadItem, DownloadStatus, EngineKind, ImportReport, InternalPage, Lifecycle, MemoryPressure,
    PasswordMeta,
};
use imagine_engine::{EngineEvent, Rect};
use imagine_engine_webview::WebViewHub;
use imagine_gpu::{FontWeight, GpuContext, GpuSurface};
use imagine_platform::{
    attach_overlay_window, configure_main_window, detach_overlay_window, detect_system_theme, format_bytes, now_ms,
    sample_memory, theme_from_winit, MemorySnapshot,
};
use imagine_search::OmniboxWorker;
use imagine_storage::{HistoryEntry, Storage};
use imagine_ui::{build_frame, ContextMenuState, FrameOutput, PlatformChrome, RenderInput, UiAction, UiState};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, Position};
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{Window, WindowId};

use crate::ctxmenu;
use crate::shortcuts::{map_edit_event, map_shortcut_event, map_webview_shortcut, EditCmd, ShortcutCmd};
use crate::tabs::{restore_browser, session_from_browser, TabManager, TabSideEffect};
use crate::Args;

const MEMORY_INTERVAL: Duration = Duration::from_secs(5);
const SESSION_INTERVAL: Duration = Duration::from_secs(30);
const TICK_ACTIVE: Duration = Duration::from_millis(100);
const TICK_LOADING: Duration = Duration::from_millis(33);
const LOAD_TIMEOUT: Duration = Duration::from_secs(20);
const TICK_IDLE: Duration = Duration::from_millis(500);
const TOAST_DURATION: Duration = Duration::from_millis(2400);
const ZOOM_STEP: f64 = 0.10;

/// Origine (`scheme://hôte[:port]`) d'une URL http(s), sinon chaîne vide.
fn origin_of(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else { return String::new() };
    if scheme != "http" && scheme != "https" {
        return String::new();
    }
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    format!("{scheme}://{host}")
}

struct OverlayWin {
    // La surface doit être détruite avant la fenêtre.
    surface: GpuSurface,
    window: Arc<Window>,
    rect: Rect,
    pos: PhysicalPosition<i32>,
}

/// État d'exécution complet (créé dans `resumed`). L'ordre des champs fixe l'ordre de destruction :
/// WebViews, overlay, surface, GPU, puis fenêtre.
struct Rt {
    tabs: TabManager,
    overlay: Option<OverlayWin>,
    surface: GpuSurface,
    gpu: GpuContext,
    window: Arc<Window>,
    storage: Storage,
    browser: imagine_core::BrowserState,
    ui: UiState,
    omnibox: OmniboxWorker,
    memory: MemorySnapshot,
    modifiers: ModifiersState,
    cursor: (f32, f32),
    overlay_cursor: (f32, f32),
    last_overlay_pos: Option<PhysicalPosition<f64>>,
    last_frame: Option<FrameOutput>,
    dirty: bool,
    /// Reprendre le focus clavier pour la chrome après la prochaine synchro de la WebView.
    focus_chrome_pending: bool,
    load_started_at: Option<Instant>,
    overlay_failed: bool,
    /// La surface overlay n'est pas transparente (ex. DX12 sans DirectComposition) : fenêtre
    /// opaque cadrée exactement sur le panneau.
    overlay_opaque: bool,
    quit: bool,
    smoke: bool,
    last_memory: Instant,
    last_session_save: Instant,
    last_saved_session: Option<imagine_storage::SavedSession>,
    // Caches paresseux : remplis uniquement quand la page interne correspondante est ouverte.
    active_bookmarked: bool,
    matching_passwords: Vec<PasswordMeta>,
    history_cache: Vec<HistoryEntry>,
    bookmarks_cache: Vec<Bookmark>,
    passwords_cache: Vec<PasswordMeta>,
    downloads: Vec<DownloadItem>,
    /// Navigateurs détectés : analysés uniquement à l'ouverture de `imagine://import`.
    detected_browsers: Vec<DetectedBrowser>,
    detected_scanned: bool,
    last_import_report: Option<ImportReport>,
    imported_cookies_count: usize,
    next_download_id: u64,
    toast_until: Option<Instant>,
}

pub struct App {
    args: Args,
    rt: Option<Rt>,
    failed: bool,
}

impl App {
    pub fn new(args: Args) -> Self {
        Self { args, rt: None, failed: false }
    }

    pub fn failed(&self) -> bool {
        self.failed
    }

    fn after(&mut self, el: &ActiveEventLoop) {
        if let Some(rt) = self.rt.as_mut() {
            if rt.quit {
                rt.shutdown();
                el.exit();
            }
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.rt.is_some() {
            return;
        }
        match Rt::new(el, &self.args) {
            Ok(mut rt) => {
                if rt.smoke {
                    match rt.run_smoke(el) {
                        Ok(()) => {}
                        Err(e) => {
                            println!("SMOKE_TEST_FAIL {e}");
                            self.failed = true;
                        }
                    }
                    rt.quit = true;
                }
                self.rt = Some(rt);
                self.after(el);
            }
            Err(e) => {
                eprintln!("initialisation impossible : {e}");
                if self.args.smoke_test {
                    println!("SMOKE_TEST_FAIL {e}");
                }
                self.failed = true;
                el.exit();
            }
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(rt) = self.rt.as_mut() else { return };
        if id == rt.window.id() {
            rt.main_event(el, event);
        } else if rt.overlay.as_ref().is_some_and(|o| o.window.id() == id) {
            rt.overlay_event(event);
        }
        self.after(el);
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        if let Some(rt) = self.rt.as_mut() {
            if !rt.smoke {
                rt.tick(el);
            }
        }
        self.after(el);
    }
}

impl Rt {
    fn new(el: &ActiveEventLoop, args: &Args) -> Result<Self, String> {
        let smoke = args.smoke_test;
        let storage = if smoke {
            Storage::open_in_memory()
        } else {
            Storage::open_default().or_else(|e| {
                tracing::warn!("stockage par défaut indisponible ({e}), repli en mémoire");
                Storage::open_in_memory()
            })
        }
        .map_err(|e| format!("stockage : {e}"))?;
        let now = now_ms();
        let settings = storage.load_settings();
        let shortcuts = storage.load_shortcuts();
        let session = if smoke { None } else { storage.load_session() };
        let last_saved_session = session.clone();
        let mut browser = restore_browser(session, settings, shortcuts, now);
        if let Some(url) = &args.url {
            browser.open_url_in_new_tab(url, now);
        }

        let attrs = Window::default_attributes()
            .with_title("Imagine")
            .with_inner_size(LogicalSize::new(1280.0, 820.0))
            .with_min_inner_size(LogicalSize::new(720.0, 480.0))
            .with_decorations(cfg!(target_os = "macos"));
        let window = Arc::new(el.create_window(attrs).map_err(|e| format!("fenêtre : {e}"))?);
        configure_main_window(&window);
        let (gpu, surface) = GpuContext::new_with_window(Arc::clone(&window)).map_err(|e| format!("GPU : {e}"))?;

        let web_dir = storage
            .data_dir()
            .map(|d| d.join("webview"))
            .unwrap_or_else(|| std::env::temp_dir().join("imagine-webview"));
        let hub = WebViewHub::new(web_dir).with_downloads_dir(imagine_platform::downloads_dir());
        let (tx, rx) = crossbeam_channel::unbounded::<EngineEvent>();
        let now_i = Instant::now();
        let imported_cookies_count = storage.count_imported_cookies();
        Ok(Self {
            tabs: TabManager::new(hub, tx, rx),
            overlay: None,
            surface,
            gpu,
            window,
            storage,
            browser,
            ui: UiState::default(),
            omnibox: OmniboxWorker::spawn(),
            memory: sample_memory(),
            modifiers: ModifiersState::empty(),
            cursor: (0.0, 0.0),
            overlay_cursor: (0.0, 0.0),
            last_overlay_pos: None,
            last_frame: None,
            dirty: true,
            focus_chrome_pending: false,
            load_started_at: None,
            overlay_failed: false,
            overlay_opaque: false,
            quit: false,
            smoke,
            last_memory: now_i,
            last_session_save: now_i,
            last_saved_session,
            active_bookmarked: false,
            matching_passwords: Vec::new(),
            history_cache: Vec::new(),
            bookmarks_cache: Vec::new(),
            passwords_cache: Vec::new(),
            downloads: Vec::new(),
            detected_browsers: Vec::new(),
            detected_scanned: false,
            last_import_report: None,
            imported_cookies_count,
            next_download_id: 1,
            toast_until: None,
        })
    }

    // ---------- Données de pages et toasts ----------

    fn active_page(&self) -> Option<InternalPage> {
        self.browser.active_tab_meta().and_then(|t| InternalPage::from_url(&t.url))
    }

    /// Rafraîchit favori/identifiants de l'onglet actif et les listes de la page interne ouverte.
    /// Hors `imagine://passwords`, plus aucun secret n'est conservé en mémoire.
    fn refresh_page_data(&mut self) {
        let url = self.browser.active_tab_meta().map(|t| t.url.clone()).unwrap_or_default();
        let is_web = url.starts_with("http://") || url.starts_with("https://");
        self.active_bookmarked = is_web && self.storage.is_bookmarked(&url);
        self.matching_passwords = if is_web { self.storage.find_passwords_for_origin(&url).unwrap_or_default() } else { Vec::new() };
        let page = self.active_page();
        if page != Some(InternalPage::History) {
            self.history_cache = Vec::new();
        }
        if page != Some(InternalPage::Bookmarks) {
            self.bookmarks_cache = Vec::new();
        }
        if page != Some(InternalPage::Passwords) {
            self.passwords_cache = Vec::new();
        }
        if page != Some(InternalPage::Import) {
            self.detected_browsers = Vec::new();
            self.detected_scanned = false;
        }
        match page {
            Some(InternalPage::Import) => {
                if !self.detected_scanned {
                    self.detected_browsers = imagine_storage::detect_installed_browsers();
                    self.detected_scanned = true;
                }
            }
            Some(InternalPage::History) => {
                self.history_cache = if self.ui.history_search.trim().is_empty() {
                    self.storage.recent_history(100)
                } else {
                    self.storage.search_history(&self.ui.history_search, 100)
                }
                .unwrap_or_default();
            }
            Some(InternalPage::Bookmarks) => self.bookmarks_cache = self.storage.list_bookmarks().unwrap_or_default(),
            Some(InternalPage::Passwords) => self.passwords_cache = self.storage.list_passwords().unwrap_or_default(),
            _ => {
                self.ui.clear_sensitive();
                if self.ui.add_password_open {
                    self.ui.close_add_password();
                }
            }
        }
        self.dirty = true;
    }

    fn show_toast(&mut self, msg: impl Into<String>) {
        self.ui.toast = Some(msg.into());
        self.toast_until = Some(Instant::now() + TOAST_DURATION);
        self.dirty = true;
    }

    /// Applique les effets de bord produits par les onglets (identifiants, téléchargements, URL).
    fn handle_effects(&mut self) {
        for fx in std::mem::take(&mut self.tabs.pending_effects) {
            match fx {
                TabSideEffect::ActiveUrlChanged => {
                    self.ui.find_results = None;
                    self.refresh_page_data();
                }
                TabSideEffect::FindResults { current, total } => {
                    if self.ui.find_open && !self.ui.find_query.is_empty() {
                        self.ui.find_results = Some((current, total));
                        self.dirty = true;
                    }
                }
                TabSideEffect::Shortcut { key, meta, ctrl, shift, alt } => {
                    if let Some(cmd) = map_webview_shortcut(&key, meta, ctrl, shift, alt) {
                        if matches!(
                            cmd,
                            ShortcutCmd::OpenOmnibox
                                | ShortcutCmd::FindInPage
                                | ShortcutCmd::NewTab
                                | ShortcutCmd::OpenHistory
                                | ShortcutCmd::OpenBookmarks
                                | ShortcutCmd::OpenPasswords
                                | ShortcutCmd::OpenDownloads
                                | ShortcutCmd::OpenMemory
                                | ShortcutCmd::OpenSettings
                        ) {
                            imagine_platform::focus_chrome(&self.window);
                        }
                        self.run_shortcut(cmd);
                    }
                }
                TabSideEffect::ContextMenu { x, y, link_url, selection_text, image_url, is_editable } => {
                    let content = self.last_frame.as_ref().map(|f| f.content_rect);
                    let (cx, cy) = content.map_or((0.0, 0.0), |c| (c.x, c.y));
                    let items = ctxmenu::web_menu(
                        &self.browser,
                        self.active_bookmarked,
                        link_url.as_deref(),
                        selection_text.as_deref(),
                        image_url.as_deref(),
                        is_editable,
                    );
                    imagine_platform::focus_chrome(&self.window);
                    self.ui.open_context_menu(ContextMenuState { x: cx + x, y: cy + y, items });
                    self.dirty = true;
                }
                TabSideEffect::PageLoadFinished { tab, url } => self.inject_imported_cookies(tab, &url),
                TabSideEffect::CredentialsSubmitted { origin, username, password } => {
                    let known = self
                        .storage
                        .find_passwords_for_origin(&origin)
                        .unwrap_or_default()
                        .iter()
                        .find(|m| m.username == username)
                        .and_then(|m| self.storage.reveal_password(m.id).ok().flatten())
                        .is_some_and(|saved| saved == password);
                    if !known && !origin.is_empty() && !username.is_empty() && !password.is_empty() {
                        self.ui.pending_password = Some(imagine_ui::PendingPassword { origin, username, password });
                        self.dirty = true;
                    }
                }
                TabSideEffect::DownloadStarted { url, path, .. } => {
                    let filename =
                        std::path::Path::new(&path).file_name().map_or_else(|| path.clone(), |f| f.to_string_lossy().into_owned());
                    let id = self.next_download_id;
                    self.next_download_id += 1;
                    self.downloads.push(DownloadItem {
                        id,
                        url,
                        filename: filename.clone(),
                        path,
                        status: DownloadStatus::InProgress,
                        started_at_ms: now_ms(),
                    });
                    self.show_toast(format!("Téléchargement : {filename}"));
                }
                TabSideEffect::DownloadCompleted { url, path, success, .. } => {
                    let item = self
                        .downloads
                        .iter_mut()
                        .rev()
                        .find(|d| d.status == DownloadStatus::InProgress && d.path == path && d.url == url);
                    let name = item.as_ref().map(|d| d.filename.clone()).unwrap_or_default();
                    if let Some(d) = item {
                        d.status = if success { DownloadStatus::Completed } else { DownloadStatus::Failed("Échec du téléchargement".into()) };
                    }
                    self.show_toast(if success { format!("Téléchargé : {name}") } else { "Téléchargement échoué".to_string() });
                }
            }
        }
    }

    // ---------- Smoke test ----------

    fn run_smoke(&mut self, el: &ActiveEventLoop) -> Result<(), String> {
        self.redraw(el)?;
        self.ui.open_omnibox("rust ownership");
        self.ui.omnibox_suggestions = imagine_search::rank_suggestions("rust ownership", &[], &[], 8);
        self.redraw(el)?;
        let m = sample_memory();
        println!(
            "SMOKE_TEST_OK metric={} app={} total={}",
            m.metric_name,
            format_bytes(m.app_bytes),
            format_bytes(m.total_bytes)
        );
        Ok(())
    }

    // ---------- Persistance ----------

    fn save_settings(&self) {
        if let Err(e) = self.storage.save_settings(&self.browser.settings) {
            tracing::warn!("sauvegarde des réglages : {e}");
        }
    }

    fn save_session(&mut self, force: bool) {
        if self.smoke {
            return;
        }
        let s = session_from_browser(&self.browser);
        if !force && self.last_saved_session.as_ref() == Some(&s) {
            return;
        }
        if let Err(e) = self.storage.save_session(&s) {
            tracing::warn!("sauvegarde de la session : {e}");
        } else {
            self.last_saved_session = Some(s);
        }
    }

    fn shutdown(&mut self) {
        self.save_session(true);
        self.save_settings_if_real();
        self.destroy_overlay();
        self.tabs.clear();
    }

    fn save_settings_if_real(&self) {
        if !self.smoke {
            self.save_settings();
        }
    }

    // ---------- Boucle ----------

    fn tick(&mut self, el: &ActiveEventLoop) {
        let mut changed = false;
        while let Ok(ev) = self.tabs.event_rx.try_recv() {
            changed |= self.tabs.handle_event(&mut self.browser, &self.storage, ev, now_ms());
        }
        if !self.tabs.pending_effects.is_empty() {
            self.handle_effects();
            changed = true;
        }
        if self.toast_until.is_some_and(|t| Instant::now() >= t) {
            self.toast_until = None;
            self.ui.toast = None;
            changed = true;
        }
        changed |= self.tabs.poll_readers();
        changed |= self.poll_omnibox();

        if self.last_memory.elapsed() >= MEMORY_INTERVAL {
            self.last_memory = Instant::now();
            self.memory = sample_memory();
            let m = self.memory;
            changed |= self.tabs.apply_memory_policy(&mut self.browser, now_ms(), m.pressure, m.web_subprocesses_bytes);
            let minimized = self.window.is_minimized().unwrap_or(false);
            if m.pressure != MemoryPressure::Normal || minimized {
                self.trim_gpu();
            }
            if m.pressure != MemoryPressure::Normal {
                imagine_engine_webview::purge_memory_caches();
            }
            // La page mémoire affiche des chiffres vivants.
            changed |= self.browser.active_tab_meta().is_some_and(|t| InternalPage::from_url(&t.url) == Some(InternalPage::Memory));
        }
        if self.last_session_save.elapsed() >= SESSION_INTERVAL {
            self.last_session_save = Instant::now();
            self.save_session(false);
        }

        let loading = self.browser.active_tab_meta().is_some_and(|t| t.is_loading);
        if loading {
            let started = *self.load_started_at.get_or_insert_with(Instant::now);
            if started.elapsed() >= LOAD_TIMEOUT {
                // Anti-blocage : un site qui n'envoie jamais `Finished`.
                if let Some(id) = self.browser.active_tab {
                    if let Some(t) = self.browser.tabs.iter_mut().find(|t| t.id == id) {
                        t.is_loading = false;
                    }
                }
                self.ui.load_progress = 0.0;
                self.load_started_at = None;
            } else {
                self.ui.load_progress += (0.88 - self.ui.load_progress) * 0.08;
            }
            changed = true;
        } else if self.ui.load_progress > 0.0 || self.load_started_at.is_some() {
            self.ui.load_progress = 0.0;
            self.load_started_at = None;
            changed = true;
        }

        if changed {
            self.dirty = true;
        }
        if self.dirty {
            self.window.request_redraw();
        }
        let loading = self.browser.active_tab_meta().is_some_and(|t| t.is_loading);
        let busy = self.ui.omnibox_open || self.ui.find_open || self.toast_until.is_some() || loading;
        let tick = if loading { TICK_LOADING } else if busy { TICK_ACTIVE } else { TICK_IDLE };
        el.set_control_flow(ControlFlow::WaitUntil(Instant::now() + tick));
    }

    /// « Libérer RAM » : hiberne les WebViews inactives non protégées et purge les caches mémoire.
    fn hibernate_all_background(&mut self) {
        let ids: Vec<_> = self
            .browser
            .tabs
            .iter()
            .filter(|t| {
                Some(t.id) != self.browser.active_tab
                    && t.engine == EngineKind::WebView
                    && !t.protection.is_protected()
                    && matches!(t.lifecycle, Lifecycle::Live | Lifecycle::Throttled)
            })
            .map(|t| t.id)
            .collect();
        let n = ids.into_iter().filter(|&id| self.tabs.hibernate(&mut self.browser, id)).count();
        self.trim_gpu();
        imagine_engine_webview::purge_memory_caches();
        self.memory = sample_memory();
        self.show_toast(format!("{n} onglet(s) mis en veille"));
    }

    fn trim_gpu(&mut self) {
        match self.overlay.as_mut() {
            Some(o) => self.gpu.trim_memory(&mut [&mut self.surface, &mut o.surface]),
            None => self.gpu.trim_memory(&mut [&mut self.surface]),
        }
    }

    fn poll_omnibox(&mut self) -> bool {
        let mut changed = false;
        while let Some(u) = self.omnibox.try_recv() {
            if self.ui.omnibox_open && u.query == self.ui.omnibox_input {
                self.ui.omnibox_selected = self.ui.omnibox_selected.min(u.suggestions.len().saturating_sub(1));
                self.ui.omnibox_suggestions = u.suggestions;
                changed = true;
            }
        }
        changed
    }

    fn omnibox_refresh(&mut self) {
        let q = self.ui.omnibox_input.clone();
        let hits = if q.trim().is_empty() { self.storage.recent_history(8) } else { self.storage.search_history(&q, 8) }
            .unwrap_or_default();
        self.omnibox.request(q, hits, self.browser.settings.google_suggestions_enabled);
        self.poll_omnibox();
    }

    // ---------- Événements fenêtre ----------

    fn logical(&self, p: PhysicalPosition<f64>, win: &Window) -> (f32, f32) {
        let l = p.to_logical::<f64>(win.scale_factor());
        (l.x as f32, l.y as f32)
    }

    fn main_event(&mut self, el: &ActiveEventLoop, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => self.quit = true,
            WindowEvent::Resized(size) => {
                self.gpu.resize_surface(&mut self.surface, size.width, size.height);
                if size.width == 0 || size.height == 0 {
                    self.trim_gpu();
                }
                self.dirty = true;
            }
            WindowEvent::ScaleFactorChanged { .. } | WindowEvent::ThemeChanged(_) | WindowEvent::Moved(_) => {
                self.dirty = true;
            }
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::KeyboardInput { event, .. } => self.on_key(&event),
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor = self.logical(position, &self.window);
                let hover = self.last_frame.as_ref().and_then(|f| f.hit_test_main(self.cursor.0, self.cursor.1));
                self.set_hover(hover);
            }
            WindowEvent::CursorLeft { .. } => self.set_hover(None),
            WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Left, .. } => {
                let outside_overlay = self.overlay.as_ref().is_some_and(|o| {
                    let (x, y) = self.cursor;
                    !(x >= o.rect.x && x < o.rect.x + o.rect.width && y >= o.rect.y && y < o.rect.y + o.rect.height)
                });
                if outside_overlay && (self.ui.omnibox_open || self.ui.menu_open || self.ui.context_menu.is_some()) {
                    self.ui.close_omnibox();
                    self.ui.menu_open = false;
                    self.ui.close_context_menu();
                    self.dirty = true;
                } else {
                    let hit = self.last_frame.as_ref().and_then(|f| f.hit_test_main(self.cursor.0, self.cursor.1));
                    if let Some(a) = hit {
                        self.dispatch(a);
                    }
                }
            }
            WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Right, .. } => {
                self.on_right_click();
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let dy = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y * 48.0,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32,
                };
                if self.browser.active_tab_meta().is_some_and(|t| t.engine == EngineKind::Reader) {
                    self.ui.reader_scroll_y = (self.ui.reader_scroll_y - dy).max(0.0);
                    let y = f64::from(self.ui.reader_scroll_y);
                    if let Some(id) = self.browser.active_tab {
                        if let Some(t) = self.browser.tabs.iter_mut().find(|t| t.id == id) {
                            t.scroll_y = y;
                        }
                    }
                    self.dirty = true;
                } else if self.browser.active_tab_meta().is_some_and(|t| t.engine == EngineKind::Native) {
                    self.ui.page_scroll_y = (self.ui.page_scroll_y - dy).max(0.0);
                    self.dirty = true;
                }
            }
            WindowEvent::RedrawRequested => {
                if let Err(e) = self.redraw(el) {
                    tracing::error!("rendu : {e}");
                }
            }
            _ => {}
        }
        if self.dirty {
            self.window.request_redraw();
        }
    }

    /// Clic droit sur la fenêtre principale : menu contextuel selon la zone survolée.
    fn on_right_click(&mut self) {
        imagine_platform::focus_chrome(&self.window);
        let (x, y) = self.cursor;
        let hit = self.last_frame.as_ref().and_then(|f| f.hit_test_main(x, y));
        if hit == Some(UiAction::CloseContextMenu) {
            // Menu déjà ouvert : le fond (mode inline) ne fait que le refermer.
            self.ui.close_context_menu();
            self.dirty = true;
            return;
        }
        let items = match hit {
            Some(UiAction::ActivateTab(id) | UiAction::CloseTab(id)) => ctxmenu::tab_menu(&self.browser, id),
            Some(UiAction::OpenOmnibox) => ctxmenu::omnibox_menu(&self.browser),
            Some(UiAction::OpenUrl(url)) => ctxmenu::link_menu(&self.browser, &url),
            _ => ctxmenu::page_menu(&self.browser),
        };
        if !items.is_empty() {
            self.ui.open_context_menu(ContextMenuState { x, y, items });
            self.dirty = true;
        }
    }

    fn overlay_event(&mut self, event: WindowEvent) {
        match event {
            WindowEvent::KeyboardInput { event, .. } => self.on_key(&event),
            WindowEvent::CursorMoved { position, .. } => {
                self.last_overlay_pos = Some(position);
                if let Some(o) = &self.overlay {
                    self.overlay_cursor = self.logical(position, &o.window);
                }
                let hover = self.last_frame.as_ref().and_then(|f| f.hit_test_overlay(self.overlay_cursor.0, self.overlay_cursor.1));
                self.set_hover(hover);
            }
            WindowEvent::CursorLeft { .. } => self.set_hover(None),
            WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Left, .. } => {
                if let Some(o) = &self.overlay {
                    // Le curseur peut ne pas avoir été rafraîchi avant le clic.
                    if let Some(p) = self.last_overlay_pos {
                        self.overlay_cursor = self.logical(p, &o.window);
                    }
                }
                let hit = self.last_frame.as_ref().and_then(|f| f.hit_test_overlay(self.overlay_cursor.0, self.overlay_cursor.1));
                if let Some(a) = hit {
                    self.dispatch(a);
                    self.dirty = true;
                    self.window.request_redraw();
                }
            }
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::RedrawRequested | WindowEvent::Resized(_) => self.dirty = true,
            _ => {}
        }
        if self.dirty {
            self.window.request_redraw();
        }
    }

    fn set_hover(&mut self, hover: Option<UiAction>) {
        if self.ui.hovered_action != hover {
            self.ui.hovered_action = hover;
            self.dirty = true;
        }
    }

    // ---------- Clavier ----------

    fn on_key(&mut self, event: &KeyEvent) {
        if event.state != ElementState::Pressed {
            return;
        }
        let editing = self.ui.omnibox_open
            || self.ui.add_shortcut_open
            || self.ui.add_password_open
            || self.ui.find_open
            || self.ui.history_search_focused;
        let edit_cmd = map_edit_event(event, self.modifiers);
        if editing {
            // Copier / coller / couper / tout sélectionner passent AVANT les raccourcis globaux.
            if let Some(e @ (EditCmd::Copy | EditCmd::Paste | EditCmd::Cut | EditCmd::SelectAll)) = edit_cmd.clone() {
                self.apply_edit(e);
                return;
            }
        } else if edit_cmd == Some(EditCmd::Copy) {
            // Hors édition : Cmd/Ctrl+C copie l'URL de l'onglet actif.
            let url = self.browser.active_tab_meta().map(|t| t.url.clone()).filter(|u| !u.is_empty());
            if let Some(url) = url {
                let ok = imagine_platform::write_clipboard_text(&url);
                self.show_toast(if ok { "URL copiée" } else { "Copie indisponible" });
            }
            return;
        }
        let mut translated = None;
        if let Some(cmd) = map_shortcut_event(event, self.modifiers) {
            if editing && matches!(cmd, ShortcutCmd::Back | ShortcutCmd::Forward) {
                // Cmd+←/→ : début / fin de ligne dans l'éditeur (standard macOS).
                if matches!(event.logical_key, Key::Named(NamedKey::ArrowLeft | NamedKey::ArrowRight)) {
                    translated = Some(if cmd == ShortcutCmd::Back { EditCmd::Home } else { EditCmd::End });
                }
            } else {
                self.run_shortcut(cmd);
                return;
            }
        }
        let Some(edit) = translated.or(edit_cmd) else { return };
        self.apply_edit(edit);
    }

    fn apply_edit(&mut self, edit: EditCmd) {
        if self.ui.add_password_open {
            self.on_add_password_edit(edit);
        } else if self.ui.add_shortcut_open {
            self.on_add_shortcut_edit(edit);
        } else if self.ui.omnibox_open {
            self.on_omnibox_edit(edit);
        } else if self.ui.find_open {
            self.on_find_edit(edit);
        } else if self.ui.history_search_focused {
            self.on_history_search_edit(edit);
        }
    }

    fn run_shortcut(&mut self, cmd: ShortcutCmd) {
        let action = match cmd {
            ShortcutCmd::OpenOmnibox => UiAction::OpenOmnibox,
            ShortcutCmd::NewTab => UiAction::NewTab,
            ShortcutCmd::CloseTab => match self.browser.active_tab {
                Some(id) => UiAction::CloseTab(id),
                None => return,
            },
            ShortcutCmd::Reload => UiAction::Reload,
            ShortcutCmd::Back => UiAction::GoBack,
            ShortcutCmd::Forward => UiAction::GoForward,
            ShortcutCmd::ToggleLayout => UiAction::ToggleLayout,
            ShortcutCmd::ToggleReader => UiAction::ToggleReaderMode,
            ShortcutCmd::OpenMemory => UiAction::OpenInternalPage(InternalPage::Memory),
            ShortcutCmd::ToggleBookmark => UiAction::ToggleBookmark,
            ShortcutCmd::OpenHistory => UiAction::OpenInternalPage(InternalPage::History),
            ShortcutCmd::OpenBookmarks => UiAction::OpenInternalPage(InternalPage::Bookmarks),
            ShortcutCmd::OpenDownloads => UiAction::OpenInternalPage(InternalPage::Downloads),
            ShortcutCmd::FindInPage => UiAction::OpenFindInPage,
            ShortcutCmd::ReopenClosedTab => {
                self.browser.reopen_closed_tab(now_ms());
                self.ui.page_scroll_y = 0.0;
                self.refresh_page_data();
                return;
            }
            ShortcutCmd::NextTab | ShortcutCmd::PrevTab | ShortcutCmd::LastTab => {
                let now = now_ms();
                match cmd {
                    ShortcutCmd::NextTab => self.browser.activate_next_tab(now),
                    ShortcutCmd::PrevTab => self.browser.activate_prev_tab(now),
                    _ => self.browser.activate_last_tab(now),
                };
                self.ui.page_scroll_y = 0.0;
                self.refresh_page_data();
                self.dirty = true;
                return;
            }
            ShortcutCmd::FindNext | ShortcutCmd::FindPrev => {
                if !self.ui.find_open {
                    imagine_platform::focus_chrome(&self.window);
                    UiAction::OpenFindInPage
                } else if cmd == ShortcutCmd::FindNext {
                    UiAction::FindNext
                } else {
                    UiAction::FindPrev
                }
            }
            ShortcutCmd::OpenSettings => UiAction::OpenInternalPage(InternalPage::Settings),
            ShortcutCmd::OpenPasswords => UiAction::OpenInternalPage(InternalPage::Passwords),
            ShortcutCmd::HibernateAllBackground => UiAction::HibernateAllBackground,
            ShortcutCmd::Quit => {
                self.quit = true;
                return;
            }
            ShortcutCmd::ZoomIn => {
                self.adjust_zoom(ZOOM_STEP);
                return;
            }
            ShortcutCmd::ZoomOut => {
                self.adjust_zoom(-ZOOM_STEP);
                return;
            }
            ShortcutCmd::ZoomReset => UiAction::ResetZoom,
            ShortcutCmd::ActivateTab(i) => match self.browser.tabs.get(i) {
                Some(t) => UiAction::ActivateTab(t.id),
                None => return,
            },
            ShortcutCmd::Escape => {
                if self.ui.context_menu.is_some() {
                    self.ui.close_context_menu();
                } else if self.ui.add_password_open {
                    self.ui.close_add_password();
                } else if self.ui.add_shortcut_open {
                    self.ui.close_add_shortcut();
                } else if self.ui.omnibox_open {
                    self.ui.close_omnibox();
                } else if self.ui.find_open {
                    self.dispatch(UiAction::CloseFindInPage);
                } else if self.ui.pending_password.is_some() {
                    self.ui.pending_password = None;
                } else if self.ui.menu_open {
                    self.ui.menu_open = false;
                } else if self.ui.history_search_focused {
                    self.ui.history_search_focused = false;
                }
                self.dirty = true;
                return;
            }
        };
        self.dispatch(action);
    }

    /// Zoom de l'onglet actif (WebView uniquement), borné par `BrowserState`.
    fn adjust_zoom(&mut self, delta: f64) {
        if !self.browser.active_tab_meta().is_some_and(|t| t.engine == EngineKind::WebView) {
            return;
        }
        if let Some(z) = self.browser.adjust_active_zoom(delta) {
            self.tabs.with_active(&self.browser, |r| r.set_zoom(z));
            self.show_toast(format!("Zoom {}%", (z * 100.0).round()));
        }
    }

    fn on_omnibox_edit(&mut self, edit: EditCmd) {
        match edit {
            EditCmd::Submit | EditCmd::ShiftSubmit => self.submit_omnibox(),
            EditCmd::Copy => {
                let ok = imagine_platform::write_clipboard_text(&self.ui.omnibox_input);
                self.show_toast(if ok { "Copié" } else { "Copie indisponible" });
            }
            EditCmd::Up => self.ui.omnibox_select_prev(),
            EditCmd::Down => self.ui.omnibox_select_next(),
            EditCmd::Complete => {
                if self.ui.omnibox_apply_tab_completion() {
                    self.omnibox_refresh();
                }
            }
            EditCmd::Backspace => {
                self.ui.omnibox_backspace();
                self.omnibox_refresh();
            }
            EditCmd::Delete => {
                self.ui.omnibox_delete();
                self.omnibox_refresh();
            }
            EditCmd::Insert(s) => {
                self.ui.omnibox_insert_str(&s);
                self.omnibox_refresh();
            }
            EditCmd::Paste => {
                if let Some(t) = imagine_platform::read_clipboard_text() {
                    self.ui.omnibox_insert_str(&t.replace(['\r', '\n'], " "));
                    self.omnibox_refresh();
                }
            }
            EditCmd::SelectAll => self.ui.omnibox_select_all(),
            EditCmd::Cut => {
                let t = self.ui.omnibox_cut();
                let ok = imagine_platform::write_clipboard_text(&t);
                self.omnibox_refresh();
                self.show_toast(if ok { "Coupé" } else { "Copie indisponible" });
            }
            EditCmd::DeleteWordBackward => {
                self.ui.omnibox_delete_word_backward();
                self.omnibox_refresh();
            }
            EditCmd::Left => self.ui.omnibox_move_left(),
            EditCmd::Right => self.ui.omnibox_move_right(),
            EditCmd::Home => self.ui.omnibox_move_home(),
            EditCmd::End => self.ui.omnibox_move_end(),
        }
        self.dirty = true;
    }

    fn on_add_shortcut_edit(&mut self, edit: EditCmd) {
        match edit {
            EditCmd::Submit | EditCmd::ShiftSubmit => {
                self.dispatch(UiAction::SubmitAddShortcut);
                return;
            }
            EditCmd::Complete => self.ui.add_shortcut_focus_url = !self.ui.add_shortcut_focus_url,
            EditCmd::Copy => {
                let t = if self.ui.add_shortcut_focus_url { self.ui.add_shortcut_url.clone() } else { self.ui.add_shortcut_title.clone() };
                let ok = imagine_platform::write_clipboard_text(&t);
                self.show_toast(if ok { "Copié" } else { "Copie indisponible" });
            }
            EditCmd::Backspace => self.ui.add_shortcut_backspace(),
            EditCmd::Insert(s) => self.ui.add_shortcut_insert(&s),
            EditCmd::Paste => {
                if let Some(t) = imagine_platform::read_clipboard_text() {
                    self.ui.add_shortcut_insert(&t.replace(['\r', '\n'], " "));
                }
            }
            _ => {}
        }
        self.dirty = true;
    }

    fn on_add_password_edit(&mut self, edit: EditCmd) {
        match edit {
            EditCmd::Submit | EditCmd::ShiftSubmit => {
                self.dispatch(UiAction::SubmitAddPassword);
                return;
            }
            EditCmd::Complete | EditCmd::Down => self.ui.add_password_next_field(),
            EditCmd::Copy => {
                let t = match self.ui.add_password_field {
                    0 => self.ui.add_password_origin.clone(),
                    1 => self.ui.add_password_user.clone(),
                    _ => self.ui.add_password_secret.clone(),
                };
                let ok = imagine_platform::write_clipboard_text(&t);
                self.show_toast(if ok { "Copié" } else { "Copie indisponible" });
            }
            EditCmd::Backspace => self.ui.add_password_backspace(),
            EditCmd::Insert(s) => self.ui.add_password_insert(&s),
            EditCmd::Paste => {
                if let Some(t) = imagine_platform::read_clipboard_text() {
                    self.ui.add_password_insert(&t.replace(['\r', '\n'], " "));
                }
            }
            _ => {}
        }
        self.dirty = true;
    }

    fn find_query_changed(&mut self) {
        self.ui.find_results = None;
        if self.ui.find_query.is_empty() {
            self.tabs.with_active(&self.browser, |r| r.clear_find_in_page());
        } else {
            let q = self.ui.find_query.clone();
            self.tabs.with_active(&self.browser, |r| r.find_in_page(&q, true));
        }
        // `window.find()` peut rendre le focus natif à la WebView.
        imagine_platform::focus_chrome(&self.window);
        self.focus_chrome_pending = true;
    }

    fn on_find_edit(&mut self, edit: EditCmd) {
        match edit {
            EditCmd::Submit => self.dispatch(UiAction::FindNext),
            EditCmd::ShiftSubmit => self.dispatch(UiAction::FindPrev),
            EditCmd::Backspace => {
                self.ui.find_backspace();
                self.find_query_changed();
            }
            EditCmd::Insert(s) => {
                self.ui.find_insert(&s);
                self.find_query_changed();
            }
            EditCmd::Copy => {
                let ok = imagine_platform::write_clipboard_text(&self.ui.find_query);
                self.show_toast(if ok { "Copié" } else { "Copie indisponible" });
            }
            EditCmd::Cut => {
                let ok = imagine_platform::write_clipboard_text(&self.ui.find_query);
                self.ui.find_clear();
                self.find_query_changed();
                self.show_toast(if ok { "Coupé" } else { "Copie indisponible" });
            }
            EditCmd::DeleteWordBackward => {
                self.ui.find_delete_word_backward();
                self.find_query_changed();
            }
            EditCmd::Paste => {
                if let Some(t) = imagine_platform::read_clipboard_text() {
                    self.ui.find_insert(&t.replace(['\r', '\n'], " "));
                    self.find_query_changed();
                }
            }
            _ => {}
        }
        self.dirty = true;
    }

    fn on_history_search_edit(&mut self, edit: EditCmd) {
        match edit {
            EditCmd::Submit | EditCmd::ShiftSubmit => self.ui.history_search_focused = false,
            EditCmd::Backspace => self.ui.history_search_backspace(),
            EditCmd::Copy => {
                let ok = imagine_platform::write_clipboard_text(&self.ui.history_search);
                self.show_toast(if ok { "Copié" } else { "Copie indisponible" });
            }
            EditCmd::Insert(s) => self.ui.history_search_insert(&s),
            EditCmd::Paste => {
                if let Some(t) = imagine_platform::read_clipboard_text() {
                    self.ui.history_search_insert(&t.replace(['\r', '\n'], " "));
                }
            }
            _ => {}
        }
        self.ui.page_scroll_y = 0.0;
        self.refresh_page_data();
    }

    // ---------- Actions ----------

    fn submit_omnibox(&mut self) {
        let raw = self.ui.omnibox_selected_target().unwrap_or_else(|| self.ui.omnibox_input.clone());
        self.ui.close_omnibox();
        if !raw.trim().is_empty() {
            self.navigate_active(&raw);
        }
    }

    fn navigate_active(&mut self, raw: &str) {
        if self.browser.navigate_active(raw, now_ms()).is_some() {
            self.ui.reader_scroll_y = 0.0;
            self.ui.page_scroll_y = 0.0;
            self.ui.find_results = None;
            self.tabs.apply_navigation(&mut self.browser);
            if self.browser.active_tab_meta().is_some_and(|t| t.engine != EngineKind::Native) {
                self.ui.load_progress = 0.12;
                self.load_started_at = Some(Instant::now());
            }
        }
    }

    fn activate(&mut self, id: imagine_core::TabId) {
        let now = now_ms();
        if let Some(prev) = self.browser.active_tab {
            if let Some(t) = self.browser.tabs.iter_mut().find(|t| t.id == prev) {
                t.last_active_ms = now;
            }
        }
        if self.ui.find_open {
            self.dispatch(UiAction::CloseFindInPage);
        }
        if self.browser.activate_tab(id, now) {
            self.ui.page_scroll_y = 0.0;
            self.ui.reader_scroll_y = self.browser.tab(id).map_or(0.0, |t| t.scroll_y as f32);
        }
    }

    fn dispatch(&mut self, action: UiAction) {
        if matches!(
            action,
            UiAction::OpenOmnibox
                | UiAction::OpenFindInPage
                | UiAction::FindNext
                | UiAction::FindPrev
                | UiAction::NewTab
                | UiAction::FocusHistorySearch
                | UiAction::OpenAddPassword
                | UiAction::OpenAddShortcut
                | UiAction::PasteIntoOmnibox
        ) {
            imagine_platform::focus_chrome(&self.window);
        }
        // Toute action choisie dans un menu contextuel (hors fond du panneau) le referme.
        if self.ui.context_menu.is_some() && action != UiAction::NoOp {
            self.ui.close_context_menu();
        }
        if !matches!(action, UiAction::FocusHistorySearch) {
            self.ui.history_search_focused = false;
        }
        self.dispatch_inner(action);
        self.refresh_page_data();
    }

    fn dispatch_inner(&mut self, action: UiAction) {
        let now = now_ms();
        match action {
            UiAction::ActivateTab(id) => self.activate(id),
            UiAction::CloseTab(id) => {
                self.tabs.close(&mut self.browser, id, now);
                self.ui.reader_scroll_y = 0.0;
                self.ui.page_scroll_y = 0.0;
            }
            UiAction::NewTab => {
                self.browser.open_new_tab(now);
                self.ui.reader_scroll_y = 0.0;
                self.ui.page_scroll_y = 0.0;
                self.ui.open_omnibox("");
                self.omnibox_refresh();
            }
            UiAction::GoBack => {
                self.tabs.with_active(&self.browser, |r| r.go_back());
            }
            UiAction::GoForward => {
                self.tabs.with_active(&self.browser, |r| r.go_forward());
            }
            UiAction::Reload => {
                if !self.tabs.with_active(&self.browser, |r| r.reload()) {
                    if let Some(id) = self.browser.active_tab {
                        self.browser.mark_tab_live(id);
                    }
                }
            }
            UiAction::OpenOmnibox => {
                let initial = match self.browser.active_tab_meta() {
                    Some(t) if InternalPage::from_url(&t.url) != Some(InternalPage::NewTab) => t.url.clone(),
                    _ => String::new(),
                };
                self.ui.open_omnibox(&initial);
                self.omnibox_refresh();
            }
            UiAction::CloseOmnibox => self.ui.close_omnibox(),
            UiAction::SelectSuggestion(i) => {
                let target = self.ui.omnibox_suggestions.get(i).map(|s| s.target_url.clone());
                self.ui.close_omnibox();
                self.destroy_overlay();
                if let Some(t) = target.filter(|t| !t.trim().is_empty()) {
                    self.navigate_active(&t);
                }
                self.dirty = true;
                self.window.request_redraw();
            }
            UiAction::OpenUrl(url) => self.navigate_active(&url),
            UiAction::OpenAddShortcut => self.ui.open_add_shortcut(),
            UiAction::SubmitAddShortcut => {
                let (t, u) = (self.ui.add_shortcut_title.clone(), self.ui.add_shortcut_url.clone());
                if self.browser.add_shortcut(&t, &u).is_some() {
                    if let Err(e) = self.storage.save_shortcuts(&self.browser.shortcuts) {
                        tracing::warn!("sauvegarde des raccourcis : {e}");
                    }
                    self.ui.close_add_shortcut();
                }
            }
            UiAction::CancelAddShortcut => self.ui.close_add_shortcut(),
            UiAction::FocusAddShortcutTitle => self.ui.add_shortcut_focus_url = false,
            UiAction::FocusAddShortcutUrl => self.ui.add_shortcut_focus_url = true,
            UiAction::RemoveShortcut(id) => {
                if self.browser.remove_shortcut(&id) {
                    let _ = self.storage.save_shortcuts(&self.browser.shortcuts);
                }
            }
            UiAction::ToggleLayout => {
                self.browser.toggle_layout();
                self.save_settings_if_real();
            }
            UiAction::ToggleMenu => {
                if self.ui.menu_open {
                    self.ui.menu_open = false;
                } else {
                    self.ui.close_omnibox();
                    self.ui.menu_open = true;
                }
            }
            UiAction::CycleTheme => {
                self.browser.cycle_theme();
                self.save_settings_if_real();
            }
            UiAction::OpenInternalPage(p) => {
                self.ui.menu_open = false;
                let on_native = self.browser.active_tab_meta().is_some_and(|t| t.engine == EngineKind::Native);
                if on_native {
                    self.navigate_active(p.url());
                } else {
                    self.browser.open_url_in_new_tab(p.url(), now);
                }
            }
            UiAction::ToggleReaderMode => {
                self.ui.menu_open = false;
                let Some(meta) = self.browser.active_tab_meta() else { return };
                let target = match meta.engine {
                    EngineKind::WebView => EngineKind::Reader,
                    EngineKind::Reader => EngineKind::WebView,
                    EngineKind::Native => return,
                };
                let id = meta.id;
                if self.browser.switch_active_engine(target) {
                    self.tabs.drop_tab(id);
                    self.ui.reader_scroll_y = 0.0;
                }
            }
            UiAction::HibernateTab(id) => {
                self.tabs.hibernate(&mut self.browser, id);
            }
            UiAction::HibernateAllBackground => self.hibernate_all_background(),
            UiAction::ToggleEcoMode => {
                let policy = &mut self.browser.settings.memory_policy;
                let enable = policy.max_live_webviews > 1;
                policy.throttle_after_ms = 0;
                let toast = if enable {
                    policy.max_live_webviews = 1;
                    policy.min_protect_after_active_ms = 5_000;
                    policy.hibernate_after_ms = 60_000;
                    "Mode Éco activé (1 WebView max)"
                } else {
                    policy.max_live_webviews = 2;
                    policy.min_protect_after_active_ms = 10_000;
                    policy.hibernate_after_ms = 120_000;
                    "Mode Standard (2 WebViews max)"
                };
                self.save_settings_if_real();
                if enable {
                    self.hibernate_all_background();
                }
                self.show_toast(toast);
            }
            UiAction::TogglePinTab(id) => {
                self.browser.toggle_pin(id);
            }
            UiAction::ToggleAdblock => {
                let s = &mut self.browser.settings;
                s.adblock_enabled = !s.adblock_enabled;
                self.save_settings_if_real();
            }
            UiAction::ToggleGoogleSuggestions => {
                let s = &mut self.browser.settings;
                s.google_suggestions_enabled = !s.google_suggestions_enabled;
                self.save_settings_if_real();
            }
            UiAction::AdjustMaxLiveWebviews(d) => {
                let p = &mut self.browser.settings.memory_policy;
                p.max_live_webviews = (p.max_live_webviews as i64 + i64::from(d)).clamp(1, 16) as usize;
                self.save_settings_if_real();
            }
            UiAction::WindowMinimize => self.window.set_minimized(true),
            UiAction::WindowMaximize => self.window.set_maximized(!self.window.is_maximized()),
            UiAction::WindowClose => self.quit = true,
            UiAction::NoOp => {}
            UiAction::StopLoading => {
                self.tabs.with_active(&self.browser, |r| r.stop());
                if let Some(id) = self.browser.active_tab {
                    if let Some(t) = self.browser.tabs.iter_mut().find(|t| t.id == id) {
                        t.is_loading = false;
                    }
                }
                self.ui.load_progress = 0.0;
                self.load_started_at = None;
            }
            UiAction::StartWindowDrag => {
                let _ = self.window.drag_window();
            }
            UiAction::ToggleBookmark => self.toggle_bookmark(now),
            UiAction::DeleteBookmark(id) => {
                let _ = self.storage.remove_bookmark(id);
            }
            UiAction::DeleteHistoryEntry(id) => {
                let _ = self.storage.delete_history_entry(id);
            }
            UiAction::ClearHistory => {
                let _ = self.storage.clear_history();
                self.show_toast("Historique effacé");
            }
            UiAction::FocusHistorySearch => self.ui.history_search_focused = true,
            UiAction::SavePendingPassword => {
                if let Some(p) = self.ui.pending_password.take() {
                    match self.storage.save_password(&p.origin, &p.username, &p.password, now) {
                        Ok(_) => {
                            if self.browser.settings.sync_os_keychain {
                                let _ = imagine_platform::os_vault_save(&p.origin, &p.username, &p.password);
                            }
                            self.show_toast("Mot de passe enregistré");
                        }
                        Err(e) => {
                            tracing::warn!("enregistrement du mot de passe : {e}");
                            self.show_toast("Échec de l'enregistrement");
                        }
                    }
                }
            }
            UiAction::DismissPendingPassword => self.ui.pending_password = None,
            UiAction::AutofillPassword(id) => self.autofill(id),
            UiAction::ToggleRevealPassword(id) => {
                if self.ui.revealed_password.as_ref().is_some_and(|(rid, _)| *rid == id) {
                    self.ui.revealed_password = None;
                } else {
                    self.ui.revealed_password = self.storage.reveal_password(id).ok().flatten().map(|s| (id, s));
                }
            }
            UiAction::CopyPassword(id) => {
                let ok = self.storage.reveal_password(id).ok().flatten().is_some_and(|s| imagine_platform::write_clipboard_text(&s));
                self.show_toast(if ok { "Mot de passe copié" } else { "Copie indisponible" });
            }
            UiAction::DeletePassword(id) => {
                let _ = self.storage.delete_password(id);
                if self.ui.revealed_password.as_ref().is_some_and(|(rid, _)| *rid == id) {
                    self.ui.revealed_password = None;
                }
                self.show_toast("Mot de passe supprimé");
            }
            UiAction::OpenAddPassword => {
                let origin = self.browser.active_tab_meta().map(|t| origin_of(&t.url)).unwrap_or_default();
                self.ui.open_add_password(&origin);
            }
            UiAction::CancelAddPassword => self.ui.close_add_password(),
            UiAction::FocusAddPasswordField(f) => self.ui.add_password_field = f.min(2),
            UiAction::SubmitAddPassword => {
                let origin = self.ui.add_password_origin.clone();
                let user = self.ui.add_password_user.clone();
                let secret = std::mem::take(&mut self.ui.add_password_secret);
                match self.storage.save_password(&origin, &user, &secret, now) {
                    Ok(_) => {
                        if self.browser.settings.sync_os_keychain {
                            let _ = imagine_platform::os_vault_save(&origin, &user, &secret);
                        }
                        self.ui.close_add_password();
                        self.show_toast("Mot de passe enregistré");
                    }
                    Err(e) => {
                        tracing::warn!("ajout du mot de passe : {e}");
                        self.ui.add_password_secret = secret;
                        self.show_toast("Site, identifiant et mot de passe requis");
                    }
                }
            }
            UiAction::OpenFindInPage => {
                if self.browser.active_tab_meta().is_some_and(|t| t.engine == EngineKind::WebView) {
                    self.ui.open_find();
                    self.focus_chrome_pending = true;
                }
            }
            UiAction::CloseFindInPage => {
                self.ui.close_find();
                self.tabs.with_active(&self.browser, |r| r.clear_find_in_page());
            }
            UiAction::FindNext | UiAction::FindPrev => {
                let forward = action == UiAction::FindNext;
                let q = self.ui.find_query.clone();
                if !q.is_empty() {
                    self.tabs.with_active(&self.browser, |r| r.find_in_page(&q, forward));
                    imagine_platform::focus_chrome(&self.window);
                }
                self.focus_chrome_pending = true;
            }
            UiAction::ResetZoom => {
                if self.browser.set_active_zoom(1.0).is_some() {
                    self.tabs.with_active(&self.browser, |r| r.set_zoom(1.0));
                }
            }
            UiAction::DuplicateTab(id) => {
                if self.browser.duplicate_tab(id, now).is_some() {
                    self.ui.reader_scroll_y = 0.0;
                    self.ui.page_scroll_y = 0.0;
                }
            }
            UiAction::CloseOtherTabs(id) => {
                let closed = self.browser.close_other_tabs(id, now);
                for c in closed {
                    self.tabs.drop_tab(c);
                }
                self.ui.reader_scroll_y = 0.0;
                self.ui.page_scroll_y = 0.0;
            }
            UiAction::OpenUrlInNewTab(url) => {
                self.browser.open_url_in_new_tab(&url, now);
                self.ui.page_scroll_y = 0.0;
            }
            UiAction::SearchGoogleInNewTab(q) => {
                self.browser.open_url_in_new_tab(&ctxmenu::google_search_url(&q), now);
                self.ui.page_scroll_y = 0.0;
            }
            UiAction::CopyText(s) => {
                let ok = imagine_platform::write_clipboard_text(&s);
                self.show_toast(if ok { "Copié" } else { "Copie indisponible" });
            }
            UiAction::PasteIntoOmnibox => {
                let text = imagine_platform::read_clipboard_text().unwrap_or_default().replace(['\r', '\n'], " ");
                self.ui.open_omnibox(&text);
                self.ui.omnibox_all_selected = false;
                self.omnibox_refresh();
            }
            UiAction::PasteAndGo => {
                let text = imagine_platform::read_clipboard_text().unwrap_or_default();
                let text = text.trim().replace(['\r', '\n'], " ");
                if text.is_empty() {
                    self.show_toast("Presse-papiers vide");
                } else {
                    self.navigate_active(&text);
                }
            }
            UiAction::PasteIntoPage => match imagine_platform::read_clipboard_text().filter(|t| !t.is_empty()) {
                Some(text) => {
                    self.tabs.with_active(&self.browser, |r| r.paste_text(&text));
                }
                None => self.show_toast("Presse-papiers vide"),
            },
            UiAction::CloseContextMenu => self.ui.close_context_menu(),
            UiAction::ImportBrowserProfile(idx) => match self.detected_browsers.get(idx).cloned() {
                Some(b) => {
                    let rep = imagine_storage::import_browser_profile(&self.storage, &b, now);
                    self.finish_import(rep);
                }
                None => self.show_toast("Navigateur introuvable"),
            },
            UiAction::ImportPasswordsCsv => self.import_passwords_csv(now),
            UiAction::ImportCookiesFile => self.import_cookies_file(),
            UiAction::ToggleOsKeychainSync => {
                let s = &mut self.browser.settings;
                s.sync_os_keychain = !s.sync_os_keychain;
                let (on, name) = (s.sync_os_keychain, imagine_platform::os_vault_name());
                self.save_settings_if_real();
                self.show_toast(format!("Synchronisation {name} : {}", if on { "activée" } else { "désactivée" }));
            }
            UiAction::LookupOsKeychain => self.lookup_os_keychain(now),
            UiAction::ImportFromOsKeychain => self.import_from_os_keychain(now),
        }
        self.dirty = true;
    }

    fn toggle_bookmark(&mut self, now: u64) {
        let Some((url, title)) = self.browser.active_tab_meta().map(|t| (t.url.clone(), t.title.clone())) else { return };
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return;
        }
        if self.storage.is_bookmarked(&url) {
            let _ = self.storage.remove_bookmark_by_url(&url);
            self.show_toast("Retiré des favoris");
        } else if self.storage.add_bookmark(&url, &title, None, now).is_ok() {
            self.show_toast("Ajouté aux favoris");
        }
    }

    fn autofill(&mut self, id: i64) {
        let user = self
            .matching_passwords
            .iter()
            .chain(self.passwords_cache.iter())
            .find(|m| m.id == id)
            .map(|m| m.username.clone())
            .or_else(|| self.storage.list_passwords().ok()?.into_iter().find(|m| m.id == id).map(|m| m.username));
        let (Some(user), Some(secret)) = (user, self.storage.reveal_password(id).ok().flatten()) else { return };
        if self.tabs.with_active(&self.browser, |r| r.autofill_credentials(&user, &secret)) {
            self.show_toast("Identifiants remplis");
        }
    }

    // ---------- Import & Trousseau ----------

    /// Mémorise le rapport, rafraîchit les compteurs et affiche un toast récapitulatif.
    fn finish_import(&mut self, rep: ImportReport) {
        self.imported_cookies_count = self.storage.count_imported_cookies();
        self.show_toast(format!(
            "Import {} : {} historiques, {} favoris, {} mots de passe",
            rep.source_label, rep.history_imported, rep.bookmarks_imported, rep.passwords_imported
        ));
        self.last_import_report = Some(rep);
    }

    fn read_picked_file(&mut self, title: &str, exts: &[&str]) -> Option<String> {
        let path = imagine_platform::pick_file_dialog(title, exts)?;
        match std::fs::read_to_string(&path) {
            Ok(txt) => Some(txt),
            Err(e) => {
                tracing::warn!("lecture du fichier d'import : {e}");
                self.show_toast("Lecture du fichier impossible");
                None
            }
        }
    }

    fn import_passwords_csv(&mut self, now: u64) {
        let Some(txt) = self.read_picked_file("Importer des mots de passe (CSV)", &["csv"]) else { return };
        match imagine_storage::import_passwords_csv(&self.storage, &txt, now) {
            Ok(n) => {
                self.last_import_report = Some(ImportReport {
                    source_label: "CSV".to_string(),
                    history_imported: 0,
                    bookmarks_imported: 0,
                    passwords_imported: n,
                    cookies_imported: 0,
                    warnings: Vec::new(),
                });
                self.show_toast(format!("{n} mot(s) de passe importé(s)"));
            }
            Err(e) => {
                tracing::warn!("import CSV : {e}");
                self.show_toast("CSV invalide : import impossible");
            }
        }
    }

    fn import_cookies_file(&mut self) {
        let Some(txt) = self.read_picked_file("Importer des cookies", &["txt", "json"]) else { return };
        match imagine_storage::import_cookies_content(&self.storage, &txt) {
            Ok(n) => {
                self.imported_cookies_count = self.storage.count_imported_cookies();
                self.last_import_report = Some(ImportReport {
                    source_label: "Cookies".to_string(),
                    history_imported: 0,
                    bookmarks_imported: 0,
                    passwords_imported: 0,
                    cookies_imported: n,
                    warnings: Vec::new(),
                });
                self.show_toast(format!("{n} cookie(s) importé(s)"));
            }
            Err(e) => {
                tracing::warn!("import cookies : {e}");
                self.show_toast("Fichier de cookies invalide");
            }
        }
    }

    /// Cherche les identifiants du site actif dans le coffre du système, les copie dans le coffre local et remplit la page.
    fn lookup_os_keychain(&mut self, now: u64) {
        let name = imagine_platform::os_vault_name();
        let url = self.browser.active_tab_meta().map(|t| t.url.clone()).unwrap_or_default();
        let origin = origin_of(&url);
        if origin.is_empty() {
            self.show_toast("Ouvrez d'abord un site web");
            return;
        }
        match imagine_platform::os_vault_lookup(&url) {
            Ok(found) if !found.is_empty() => {
                let (user, secret) = found[0].clone();
                if let Err(e) = self.storage.save_password(&origin, &user, &secret, now) {
                    tracing::warn!("copie dans le coffre local : {e}");
                }
                self.tabs.with_active(&self.browser, |r| r.autofill_credentials(&user, &secret));
                self.show_toast(format!("Rempli depuis {name}"));
            }
            Ok(_) => self.show_toast(format!("Aucun identifiant trouvé dans {name}")),
            Err(e) => {
                tracing::warn!("{name} : {e}");
                self.show_toast(format!("{name} indisponible"));
            }
        }
    }

    fn import_from_os_keychain(&mut self, now: u64) {
        let name = imagine_platform::os_vault_name();
        match imagine_platform::os_vault_list_all() {
            Ok(list) if list.is_empty() => {
                self.show_toast("Utilisez « Clé » sur un site ou l'import CSV Apple Passwords");
            }
            Ok(list) => {
                let n = list
                    .iter()
                    .filter(|(origin, user, pass)| self.storage.save_password(origin, user, pass, now).is_ok())
                    .count();
                self.last_import_report = Some(ImportReport {
                    source_label: name.to_string(),
                    history_imported: 0,
                    bookmarks_imported: 0,
                    passwords_imported: n,
                    cookies_imported: 0,
                    warnings: Vec::new(),
                });
                self.show_toast(format!("{n} mot(s) de passe importé(s) depuis {name}"));
            }
            Err(e) => {
                tracing::warn!("{name} : {e}");
                self.show_toast(format!("{name} indisponible"));
            }
        }
    }

    /// Injecte dans la WebView `tab` les cookies importés applicables à l'hôte de `url`.
    fn inject_imported_cookies(&mut self, tab: imagine_core::TabId, url: &str) {
        if self.imported_cookies_count == 0 || origin_of(url).is_empty() {
            return;
        }
        let host = imagine_platform::extract_host(url);
        let cookies = self.storage.cookies_for_host(&host).unwrap_or_default();
        if !cookies.is_empty() {
            self.tabs.with_tab(tab, |r| r.inject_cookies(&cookies));
        }
    }

    // ---------- Rendu ----------

    fn resolved_theme(&self) -> imagine_core::ResolvedTheme {
        use imagine_core::{ResolvedTheme, ThemeMode};
        match self.browser.settings.theme {
            ThemeMode::Light => ResolvedTheme::Light,
            ThemeMode::Dark => ResolvedTheme::Dark,
            ThemeMode::System => self.window.theme().map_or_else(detect_system_theme, |t| theme_from_winit(Some(t))),
        }
    }

    fn build(&self, inline: bool, w: f32, h: f32) -> FrameOutput {
        let input = RenderInput {
            browser: &self.browser,
            ui: &self.ui,
            theme: self.resolved_theme(),
            platform: PlatformChrome::current(),
            memory: self.memory,
            reader_doc: self.tabs.reader_doc(self.browser.active_tab),
            width: w,
            height: h,
            inline_overlay: inline,
            overlay_opaque: self.overlay_opaque,
            data: imagine_ui::PageData {
                active_bookmarked: self.active_bookmarked,
                matching_passwords: &self.matching_passwords,
                history: &self.history_cache,
                bookmarks: &self.bookmarks_cache,
                passwords: &self.passwords_cache,
                downloads: &self.downloads,
                detected_browsers: &self.detected_browsers,
                last_import_report: self.last_import_report.as_ref(),
                imported_cookies_count: self.imported_cookies_count,
                os_vault_name: imagine_platform::os_vault_name(),
            },
        };
        build_frame(&input)
    }

    fn redraw(&mut self, el: &ActiveEventLoop) -> Result<(), String> {
        self.dirty = false;
        let size = self.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return Ok(());
        }
        let scale = self.window.scale_factor();
        let (w, h) = ((f64::from(size.width) / scale) as f32, (f64::from(size.height) / scale) as f32);

        if self.ui.omnibox_open {
            let before = self.ui.omnibox_text_before_cursor().to_string();
            self.ui.omnibox_cursor_x_px = self.gpu.measure_text_width(&before, 15.0, FontWeight::Regular);
        }

        // Recherche dans la page et bannière mot de passe sont dockées dans la chrome : seuls
        // l'omnibox et le menu utilisent l'overlay.
        let wants_overlay = self.ui.omnibox_open || self.ui.menu_open || self.ui.context_menu.is_some();
        let active_is_webview = self.tabs.active_is_webview(&self.browser);
        let use_window = wants_overlay && active_is_webview && !self.overlay_failed;
        let mut inline = wants_overlay && !use_window;
        let mut out = self.build(inline, w, h);

        if use_window {
            let was_opaque = self.overlay_opaque;
            let mut ok = match (out.overlay_rect, out.overlay_panel_rect) {
                (Some(rect), Some(panel)) => self.ensure_overlay(el, rect, panel, scale),
                _ => false,
            };
            if ok && self.overlay_opaque != was_opaque {
                // Surface non transparente détectée : recadre la fenêtre exactement sur le panneau.
                out = self.build(inline, w, h);
                ok = match (out.overlay_rect, out.overlay_panel_rect) {
                    (Some(rect), Some(panel)) => self.ensure_overlay(el, rect, panel, scale),
                    _ => false,
                };
            }
            if !ok {
                // Repli garanti : rendu inline, WebView masquée le temps de l'overlay.
                tracing::warn!("overlay transparent indisponible, repli en rendu inline");
                self.overlay_failed = true;
                self.destroy_overlay();
                inline = true;
                out = self.build(inline, w, h);
            }
        } else {
            self.destroy_overlay();
        }

        // Repli inline (échec de création de la fenêtre overlay) : la WebView native couvrirait l'overlay.
        let hide = wants_overlay && active_is_webview && inline;
        self.tabs.sync_active(&mut self.browser, &self.window, out.content_rect, hide);
        // `set_bounds` sur la WebView peut lui redonner le focus : on le reprend après coup.
        if self.focus_chrome_pending {
            self.focus_chrome_pending = false;
            if self.ui.find_open && !self.ui.omnibox_open && !self.ui.menu_open {
                imagine_platform::focus_chrome(&self.window);
            }
        }

        let main_res = self.gpu.render(&mut self.surface, &out.main_list, scale as f32);
        if let (Some(o), Some(list)) = (self.overlay.as_mut(), out.overlay_list.as_ref()) {
            if let Err(e) = self.gpu.render(&mut o.surface, list, scale as f32) {
                tracing::warn!("rendu overlay : {e}");
            }
        }
        self.last_frame = Some(out);
        main_res.map_err(|e| e.to_string())
    }

    fn ensure_overlay(&mut self, el: &ActiveEventLoop, rect: Rect, _panel_rect: Rect, scale: f64) -> bool {
        // `rect` == `_panel_rect` quand la fenêtre est opaque (aucune marge d'ombre).
        let Ok(ip) = self.window.inner_position() else { return false };
        let pos = PhysicalPosition::new(
            ip.x + (f64::from(rect.x) * scale).round() as i32,
            ip.y + (f64::from(rect.y) * scale).round() as i32,
        );
        let (pw, ph) = ((f64::from(rect.width) * scale).ceil() as u32, (f64::from(rect.height) * scale).ceil() as u32);
        if let Some(o) = self.overlay.as_mut() {
            if o.rect != rect {
                let _ = o.window.request_inner_size(LogicalSize::new(f64::from(rect.width), f64::from(rect.height)));
                self.gpu.resize_surface(&mut o.surface, pw, ph);
                o.rect = rect;
            }
            if o.pos != pos {
                o.window.set_outer_position(Position::Physical(pos));
                o.pos = pos;
            }
            return true;
        }
        let attrs = Window::default_attributes()
            .with_title("")
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_active(false)
            .with_inner_size(LogicalSize::new(f64::from(rect.width), f64::from(rect.height)))
            .with_position(Position::Physical(pos));
        let win = match el.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                tracing::warn!("fenêtre overlay : {e}");
                return false;
            }
        };
        attach_overlay_window(&self.window, &win);
        match self.gpu.create_surface(Arc::clone(&win), true) {
            Ok(surface) if surface.transparent => {
                self.overlay = Some(OverlayWin { surface, window: win, rect, pos });
                self.window.focus_window();
                true
            }
            Ok(surface) => {
                // Pas de transparence (ex. DX12 sans DirectComposition) : on garde la fenêtre, opaque,
                // cadrée sur le panneau ; `redraw` reconstruit la frame sans marge d'ombre.
                tracing::info!("surface overlay opaque : fenêtre cadrée sur le panneau");
                self.overlay_opaque = true;
                self.overlay = Some(OverlayWin { surface, window: win, rect, pos });
                self.window.focus_window();
                true
            }
            Err(e) => {
                tracing::warn!("surface overlay : {e}");
                detach_overlay_window(&self.window, &win);
                false
            }
        }
    }

    fn destroy_overlay(&mut self) {
        if let Some(o) = self.overlay.take() {
            detach_overlay_window(&self.window, &o.window);
            self.window.focus_window();
        }
    }
}
