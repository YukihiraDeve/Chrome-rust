//! Boucle winit, rendu GPU, overlay Omnibox, actions UI et raccourcis.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use imagine_core::{
    AppSettings, Bookmark, BrowserState, DetectedBrowser, DownloadItem, DownloadStatus, EngineKind, ImportReport,
    InternalPage, Lifecycle, PasswordMeta, Shortcut, TabId,
};
use imagine_engine::Rect;
use imagine_gpu::{FontWeight, GpuContext, GpuSurface};
use imagine_platform::{
    attach_overlay_window, detach_overlay_window, detect_system_theme, format_bytes, now_ms,
    sample_memory, theme_from_winit, MemorySnapshot,
};
use imagine_search::OmniboxWorker;
use imagine_storage::{HistoryEntry, SavedSession, SavedWindows, Storage};
use imagine_ui::{build_frame, ContextMenuState, FrameOutput, PlatformChrome, RenderInput, UiAction, UiState};
use winit::dpi::{LogicalSize, PhysicalPosition, Position};
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{CursorIcon, ResizeDirection, Window};

use crate::ctxmenu;
use crate::shortcuts::{map_edit_event, map_shortcut_event, map_webview_shortcut, EditCmd, ShortcutCmd};
use crate::tabs::{TabManager, TabSideEffect};

#[path = "application.rs"]
mod application;
#[path = "drag.rs"]
mod drag;

pub use application::App;
use drag::{contains, DragKind, PointerDrag};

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

/// Ressources et préférences communes à toutes les fenêtres.
struct Shared {
    tabs: TabManager,
    owner: HashMap<TabId, u32>,
    gpu: GpuContext,
    storage: Storage,
    settings: AppSettings,
    shortcuts: Vec<Shortcut>,
    preferences_changed: bool,
    bookmarks_changed: bool,
    omnibox: OmniboxWorker,
    memory: MemorySnapshot,
    quit: bool,
    smoke: bool,
    next_window_key: u32,
    last_memory: Instant,
    last_session_save: Instant,
    last_saved_session: Option<SavedWindows>,
    unrestored_sessions: Vec<SavedSession>,
    downloads: Vec<DownloadItem>,
    last_import_report: Option<ImportReport>,
    imported_cookies_count: usize,
    next_download_id: u64,
    pointer_drag: Option<PointerDrag>,
    native_url_drag: Option<u32>,
}

struct WinState {
    key: u32,
    overlay: Option<OverlayWin>,
    surface: GpuSurface,
    window: Arc<Window>,
    browser: BrowserState,
    ui: UiState,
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
    /// La surface overlay opaque est cadrée exactement sur le panneau.
    overlay_opaque: bool,
    omnibox_request: Option<u64>,
    pre_fullscreen: Option<ContentFullscreen>,
    // Caches paresseux : remplis uniquement quand la page interne correspondante est ouverte.
    active_bookmarked: bool,
    matching_passwords: Vec<PasswordMeta>,
    history_cache: Vec<HistoryEntry>,
    bookmarks_cache: Vec<Bookmark>,
    passwords_cache: Vec<PasswordMeta>,
    detected_browsers: Vec<DetectedBrowser>,
    detected_scanned: bool,
    toast_until: Option<Instant>,
}

struct ContentFullscreen {
    tab: TabId,
    #[cfg(not(target_os = "macos"))]
    previous: Option<winit::window::Fullscreen>,
    #[cfg(not(target_os = "macos"))]
    was_maximized: bool,
}

/// Les actions qui changent la liste des fenêtres sont appliquées par App après le callback.
enum WindowCommand {
    Open(Option<String>),
    Close,
    CloseLastTab(TabId),
    Detach(TabId),
    MoveTab { tab: TabId, target: u32 },
    HibernateBackground { notify: bool },
}

struct WindowContext<'a> {
    win: &'a mut WinState,
    shared: &'a mut Shared,
    command: Option<WindowCommand>,
}

impl<'a> WindowContext<'a> {
    fn new(win: &'a mut WinState, shared: &'a mut Shared) -> Self {
        Self { win, shared, command: None }
    }

    // ---------- Données de pages et toasts ----------

    fn active_page(&self) -> Option<InternalPage> {
        self.win.browser.active_tab_meta().and_then(|t| InternalPage::from_url(&t.url))
    }

    fn refresh_bookmark_data(&mut self) {
        self.win.active_bookmarked = self.win.browser.active_tab_meta().is_some_and(|t| {
            (t.url.starts_with("http://") || t.url.starts_with("https://")) && self.shared.storage.is_bookmarked(&t.url)
        });
        if matches!(self.active_page(), Some(InternalPage::Bookmarks | InternalPage::NewTab)) {
            self.win.bookmarks_cache = self.shared.storage.list_bookmarks().unwrap_or_default();
        } else {
            self.win.bookmarks_cache.clear();
        }
    }

    /// Rafraîchit favori/identifiants de l'onglet actif et les listes de la page interne ouverte.
    /// Hors `imagine://passwords`, plus aucun secret n'est conservé en mémoire.
    fn refresh_page_data(&mut self) {
        let url = self.win.browser.active_tab_meta().map(|t| t.url.clone()).unwrap_or_default();
        let is_web = url.starts_with("http://") || url.starts_with("https://");
        self.refresh_bookmark_data();
        self.win.matching_passwords = if is_web { self.shared.storage.find_passwords_for_origin(&url).unwrap_or_default() } else { Vec::new() };
        let page = self.active_page();
        if page != Some(InternalPage::History) {
            self.win.history_cache = Vec::new();
        }
        if page != Some(InternalPage::Passwords) {
            self.win.passwords_cache = Vec::new();
        }
        if page != Some(InternalPage::Import) {
            self.win.detected_browsers = Vec::new();
            self.win.detected_scanned = false;
        }
        match page {
            Some(InternalPage::Import) => {
                if !self.win.detected_scanned {
                    self.win.detected_browsers = imagine_storage::detect_installed_browsers();
                    self.win.detected_scanned = true;
                }
            }
            Some(InternalPage::History) => {
                self.win.history_cache = if self.win.ui.history_search.trim().is_empty() {
                    self.shared.storage.recent_history(100)
                } else {
                    self.shared.storage.search_history(&self.win.ui.history_search, 100)
                }
                .unwrap_or_default();
            }
            Some(InternalPage::Bookmarks) => {}
            Some(InternalPage::Passwords) => self.win.passwords_cache = self.shared.storage.list_passwords().unwrap_or_default(),
            _ => {
                self.win.ui.clear_sensitive();
                if self.win.ui.add_password_open {
                    self.win.ui.close_add_password();
                }
            }
        }
        self.win.dirty = true;
    }

    fn show_toast(&mut self, msg: impl Into<String>) {
        self.win.ui.toast = Some(msg.into());
        self.win.ui.dock_toast = false;
        self.win.toast_until = Some(Instant::now() + TOAST_DURATION);
        self.win.dirty = true;
    }

    /// Applique les effets de bord produits par les onglets (identifiants, téléchargements, URL).
    fn handle_effects(&mut self) {
        for fx in std::mem::take(&mut self.shared.tabs.pending_effects) {
            match fx {
                TabSideEffect::ActiveUrlChanged => {
                    self.leave_fullscreen(true);
                    self.win.ui.find_results = None;
                    self.refresh_page_data();
                }
                TabSideEffect::TabCreated(tab) => {
                    self.leave_fullscreen(true);
                    self.register_tab(tab);
                    self.reset_active_tab_ui();
                }
                TabSideEffect::FullscreenChanged { tab, active } => self.fullscreen_changed(tab, active),
                TabSideEffect::FindResults { current, total } => {
                    if self.win.ui.find_open && !self.win.ui.find_query.is_empty() {
                        self.win.ui.find_results = Some((current, total));
                        self.win.dirty = true;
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
                            imagine_platform::focus_chrome(&self.win.window);
                        }
                        self.run_shortcut(cmd);
                    }
                }
                TabSideEffect::ContextMenu { x, y, link_url, selection_text, image_url, is_editable } => {
                    if self.win.ui.content_fullscreen {
                        continue;
                    }
                    let content = self.win.last_frame.as_ref().map(|f| f.content_rect);
                    let (cx, cy) = content.map_or((0.0, 0.0), |c| (c.x, c.y));
                    let items = ctxmenu::web_menu(
                        &self.win.browser,
                        self.win.active_bookmarked,
                        link_url.as_deref(),
                        selection_text.as_deref(),
                        image_url.as_deref(),
                        is_editable,
                    );
                    imagine_platform::focus_chrome(&self.win.window);
                    self.win.ui.open_context_menu(ContextMenuState { x: cx + x, y: cy + y, items });
                    self.win.dirty = true;
                }
                TabSideEffect::PageLoadFinished { tab, url } => self.inject_imported_cookies(tab, &url),
                TabSideEffect::CredentialsSubmitted { origin, username, password } => {
                    let known = self.shared.storage
                        .find_passwords_for_origin(&origin)
                        .unwrap_or_default()
                        .iter()
                        .find(|m| m.username == username)
                        .and_then(|m| self.shared.storage.reveal_password(m.id).ok().flatten())
                        .is_some_and(|saved| saved == password);
                    if !known && !origin.is_empty() && !username.is_empty() && !password.is_empty() {
                        self.win.ui.pending_password = Some(imagine_ui::PendingPassword { origin, username, password });
                        self.win.dirty = true;
                    }
                }
                TabSideEffect::DownloadStarted { url, path, .. } => {
                    let filename =
                        std::path::Path::new(&path).file_name().map_or_else(|| path.clone(), |f| f.to_string_lossy().into_owned());
                    let id = self.shared.next_download_id;
                    self.shared.next_download_id += 1;
                    self.shared.downloads.push(DownloadItem {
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
                    let item = self.shared.downloads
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
        self.win.ui.open_omnibox("rust ownership");
        self.win.ui.omnibox_suggestions = imagine_search::rank_suggestions("rust ownership", &[], &[], 8);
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

    fn save_settings(&mut self) {
        self.shared.settings = self.win.browser.settings.clone();
        self.shared.preferences_changed = true;
        if !self.shared.smoke {
            if let Err(e) = self.shared.storage.save_settings(&self.shared.settings) {
                tracing::warn!("sauvegarde des réglages : {e}");
            }
        }
    }

    fn save_shortcuts(&mut self) {
        self.shared.shortcuts.clone_from(&self.win.browser.shortcuts);
        self.shared.preferences_changed = true;
        if !self.shared.smoke {
            if let Err(e) = self.shared.storage.save_shortcuts(&self.shared.shortcuts) {
                tracing::warn!("sauvegarde des raccourcis : {e}");
            }
        }
    }

    fn register_tab(&mut self, id: TabId) {
        self.shared.owner.insert(id, self.win.key);
    }

    fn fullscreen_changed(&mut self, tab: TabId, active: bool) {
        if !active {
            if self.win.pre_fullscreen.as_ref().is_some_and(|fs| fs.tab == tab) {
                self.leave_fullscreen(false);
            }
            return;
        }
        if self.win.browser.active_tab != Some(tab) {
            self.shared.tabs.with_tab(tab, |r| r.exit_fullscreen());
            return;
        }
        if self.win.pre_fullscreen.is_some() {
            return;
        }

        self.win.close_popups();
        self.win.destroy_overlay();
        if self.win.ui.find_open {
            self.win.ui.close_find();
            self.shared.tabs.with_tab(tab, |r| r.clear_find_in_page());
        }
        self.win.focus_chrome_pending = false;
        self.win.last_frame = None;
        self.win.window.set_cursor(CursorIcon::Default);
        self.win.pre_fullscreen = Some(ContentFullscreen {
            tab,
            #[cfg(not(target_os = "macos"))]
            previous: self.win.window.fullscreen(),
            #[cfg(not(target_os = "macos"))]
            was_maximized: self.win.window.is_maximized(),
        });
        self.win.ui.content_fullscreen = true;
        self.shared.tabs.set_content_fullscreen(tab, true);
        #[cfg(not(target_os = "macos"))]
        self.win.window.set_fullscreen(Some(winit::window::Fullscreen::Borderless(None)));
        self.win.dirty = true;
    }

    fn leave_fullscreen(&mut self, initiated_by_app: bool) {
        let Some(previous) = self.win.pre_fullscreen.take() else { return };
        if initiated_by_app {
            self.shared.tabs.with_tab(previous.tab, |r| r.exit_fullscreen());
        }
        self.win.ui.content_fullscreen = false;
        self.shared.tabs.set_content_fullscreen(previous.tab, false);
        #[cfg(not(target_os = "macos"))]
        {
            self.win.window.set_fullscreen(previous.previous);
            self.win.window.set_maximized(previous.was_maximized);
        }
        self.win.last_frame = None;
        self.win.dirty = true;
    }

    fn reset_active_tab_ui(&mut self) {
        self.win.ui.page_scroll_y = 0.0;
        self.win.ui.reader_scroll_y = self.win.browser.active_tab_meta().map_or(0.0, |t| t.scroll_y as f32);
        self.win.ui.find_results = None;
        self.win.ui.load_progress = 0.0;
        self.win.load_started_at = None;
        self.refresh_page_data();
    }

    fn open_url_in_new_tab(&mut self, url: &str, now: u64) {
        self.leave_fullscreen(true);
        let id = self.win.browser.open_url_in_new_tab(url, now);
        self.register_tab(id);
    }

    fn close_tab(&mut self, id: TabId, now: u64) {
        if self.win.browser.active_tab == Some(id) {
            self.leave_fullscreen(true);
        }
        if !self.shared.tabs.close(&mut self.win.browser, id, now) {
            return;
        }
        self.shared.owner.remove(&id);
        // BrowserState crée un nouvel onglet quand le dernier est fermé.
        if let Some(active) = self.win.browser.active_tab {
            self.register_tab(active);
        }
        self.win.ui.reader_scroll_y = 0.0;
        self.win.ui.page_scroll_y = 0.0;
    }

    // ---------- Boucle ----------

    fn tick(&mut self) -> Duration {
        if self.win.toast_until.is_some_and(|t| Instant::now() >= t) {
            self.win.toast_until = None;
            self.win.ui.toast = None;
            self.win.ui.dock_toast = false;
            self.win.dirty = true;
        }

        let loading = self.win.browser.active_tab_meta().is_some_and(|t| t.is_loading);
        if loading {
            let started = *self.win.load_started_at.get_or_insert_with(Instant::now);
            if started.elapsed() >= LOAD_TIMEOUT {
                // Anti-blocage : un site qui n'envoie jamais `Finished`.
                if let Some(id) = self.win.browser.active_tab {
                    if let Some(t) = self.win.browser.tabs.iter_mut().find(|t| t.id == id) {
                        t.is_loading = false;
                    }
                }
                self.win.ui.load_progress = 0.0;
                self.win.load_started_at = None;
            } else {
                self.win.ui.load_progress += (0.88 - self.win.ui.load_progress) * 0.08;
            }
            self.win.dirty = true;
        } else if self.win.ui.load_progress > 0.0 || self.win.load_started_at.is_some() {
            self.win.ui.load_progress = 0.0;
            self.win.load_started_at = None;
            self.win.dirty = true;
        }

        if self.win.dirty {
            self.win.window.request_redraw();
        }
        let busy = self.win.ui.omnibox_open || self.win.ui.find_open || self.win.toast_until.is_some();
        if loading { TICK_LOADING } else if busy { TICK_ACTIVE } else { TICK_IDLE }
    }

    fn hibernate_background(&mut self) -> usize {
        let ids: Vec<_> = self.win.browser
            .tabs
            .iter()
            .filter(|t| {
                Some(t.id) != self.win.browser.active_tab
                    && t.engine == EngineKind::WebView
                    && !t.protection.is_protected()
                    && matches!(t.lifecycle, Lifecycle::Live | Lifecycle::Throttled)
            })
            .map(|t| t.id)
            .collect();
        let count = ids.into_iter().filter(|&id| self.shared.tabs.hibernate(&mut self.win.browser, id)).count();
        self.trim_gpu();
        self.win.dirty = true;
        count
    }

    fn trim_gpu(&mut self) {
        match self.win.overlay.as_mut() {
            Some(o) => self.shared.gpu.trim_memory(&mut [&mut self.win.surface, &mut o.surface]),
            None => self.shared.gpu.trim_memory(&mut [&mut self.win.surface]),
        }
    }

    fn omnibox_refresh(&mut self) {
        let q = self.win.ui.omnibox_input.clone();
        let hits = if q.trim().is_empty() { self.shared.storage.recent_history(8) } else { self.shared.storage.search_history(&q, 8) }
            .unwrap_or_default();
        let id = self.shared.omnibox.request(q, hits, self.win.browser.settings.google_suggestions_enabled);
        self.win.omnibox_request = Some(id);
    }

    // ---------- Événements fenêtre ----------

    fn logical(&self, p: PhysicalPosition<f64>, win: &Window) -> (f32, f32) {
        let l = p.to_logical::<f64>(win.scale_factor());
        (l.x as f32, l.y as f32)
    }

    fn main_event(&mut self, el: &ActiveEventLoop, event: WindowEvent, other_windows: &[(u32, String)]) {
        match event {
            WindowEvent::CloseRequested => self.command = Some(WindowCommand::Close),
            WindowEvent::Resized(size) => {
                self.shared.gpu.resize_surface(&mut self.win.surface, size.width, size.height);
                if size.width == 0 || size.height == 0 {
                    self.trim_gpu();
                }
                self.win.dirty = true;
            }
            WindowEvent::ScaleFactorChanged { .. } | WindowEvent::ThemeChanged(_) | WindowEvent::Moved(_) => {
                self.win.dirty = true;
            }
            WindowEvent::ModifiersChanged(m) => self.win.modifiers = m.state(),
            WindowEvent::KeyboardInput { event, .. } => self.on_key(&event),
            WindowEvent::CursorMoved { position, .. } => {
                self.win.cursor = self.logical(position, &self.win.window);
                let direction = self.win.resize_direction();
                self.win.window.set_cursor(match direction {
                    Some(ResizeDirection::East | ResizeDirection::West) => CursorIcon::EwResize,
                    Some(ResizeDirection::North | ResizeDirection::South) => CursorIcon::NsResize,
                    Some(ResizeDirection::NorthWest | ResizeDirection::SouthEast) => CursorIcon::NwseResize,
                    Some(ResizeDirection::NorthEast | ResizeDirection::SouthWest) => CursorIcon::NeswResize,
                    None => CursorIcon::Default,
                });
                self.set_hover(direction.is_none().then(|| self.hit_main()).flatten());
            }
            WindowEvent::CursorLeft { .. } => self.set_hover(None),
            WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Left, .. } => {
                self.on_left_press();
            }
            WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Right, .. } => {
                self.on_right_click(other_windows);
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let dy = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y * 48.0,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32,
                };
                if self.win.browser.active_tab_meta().is_some_and(|t| t.engine == EngineKind::Reader) {
                    self.win.ui.reader_scroll_y = (self.win.ui.reader_scroll_y - dy).max(0.0);
                    let y = f64::from(self.win.ui.reader_scroll_y);
                    if let Some(id) = self.win.browser.active_tab {
                        if let Some(t) = self.win.browser.tabs.iter_mut().find(|t| t.id == id) {
                            t.scroll_y = y;
                        }
                    }
                    self.win.dirty = true;
                } else if self.win.browser.active_tab_meta().is_some_and(|t| t.engine == EngineKind::Native) {
                    let limit = if self.active_page() == Some(InternalPage::Settings) {
                        self.win.last_frame.as_ref().map_or(f32::INFINITY, |f| imagine_ui::pages::settings_scroll_limit(f.content_rect))
                    } else {
                        f32::INFINITY
                    };
                    self.win.ui.page_scroll_y = (self.win.ui.page_scroll_y - dy).clamp(0.0, limit);
                    self.win.dirty = true;
                }
            }
            WindowEvent::RedrawRequested => {
                if let Err(e) = self.redraw(el) {
                    tracing::error!("rendu : {e}");
                }
            }
            _ => {}
        }
        if self.win.dirty {
            self.win.window.request_redraw();
        }
    }

    fn hit_main(&self) -> Option<UiAction> {
        self.win.last_frame.as_ref()?.hit_test_main(self.win.cursor.0, self.win.cursor.1)
    }

    fn on_left_press(&mut self) {
        if let Some(dir) = self.win.resize_direction() {
            let _ = self.win.window.drag_resize_window(dir);
            return;
        }
        if self.shared.native_url_drag.is_some() {
            return;
        }
        if self.win.overlay.as_ref().is_some_and(|o| !contains(o.rect, self.win.cursor)) {
            self.win.close_popups();
            return;
        }
        let kind = match self.hit_main() {
            Some(action @ UiAction::ActivateTab(tab)) if self.win.browser.tab(tab).is_some() => {
                self.dispatch(action);
                DragKind::Tab(tab)
            }
            Some(UiAction::DragCurrentUrl) => {
                let Some(tab) = self.win.browser.active_tab_meta() else { return };
                DragKind::UrlBadge { url: tab.url.clone(), title: tab.title.clone() }
            }
            Some(action) => {
                self.dispatch(action);
                return;
            }
            None => return,
        };
        self.shared.pointer_drag = Some(PointerDrag::new(self.win.key, self.win.cursor, kind));
    }

    /// Clic droit sur la fenêtre principale : menu contextuel selon la zone survolée.
    fn on_right_click(&mut self, other_windows: &[(u32, String)]) {
        if self.win.ui.content_fullscreen {
            return;
        }
        imagine_platform::focus_chrome(&self.win.window);
        let (x, y) = self.win.cursor;
        let hit = self.win.last_frame.as_ref().and_then(|f| f.hit_test_main(x, y));
        if hit == Some(UiAction::CloseContextMenu) {
            // Menu déjà ouvert : le fond (mode inline) ne fait que le refermer.
            self.win.ui.close_context_menu();
            self.win.dirty = true;
            return;
        }
        let items = match hit {
            Some(UiAction::ActivateTab(id) | UiAction::CloseTab(id)) => ctxmenu::tab_menu(&self.win.browser, id, other_windows),
            Some(UiAction::OpenOmnibox | UiAction::DragCurrentUrl) => ctxmenu::omnibox_menu(&self.win.browser),
            Some(UiAction::OpenUrl(url)) => ctxmenu::link_menu(&self.win.browser, &url),
            _ => ctxmenu::page_menu(&self.win.browser),
        };
        if !items.is_empty() {
            self.win.ui.open_context_menu(ContextMenuState { x, y, items });
            self.win.dirty = true;
        }
    }

    fn overlay_event(&mut self, event: WindowEvent) {
        match event {
            WindowEvent::KeyboardInput { event, .. } => self.on_key(&event),
            WindowEvent::CursorMoved { position, .. } => {
                self.win.last_overlay_pos = Some(position);
                if let Some(o) = &self.win.overlay {
                    self.win.overlay_cursor = self.logical(position, &o.window);
                }
                let hover = self.win.last_frame.as_ref().and_then(|f| f.hit_test_overlay(self.win.overlay_cursor.0, self.win.overlay_cursor.1));
                self.set_hover(hover);
            }
            WindowEvent::CursorLeft { .. } => self.set_hover(None),
            WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Left, .. } => {
                if let Some(o) = &self.win.overlay {
                    // Le curseur peut ne pas avoir été rafraîchi avant le clic.
                    if let Some(p) = self.win.last_overlay_pos {
                        self.win.overlay_cursor = self.logical(p, &o.window);
                    }
                }
                let hit = self.win.last_frame.as_ref().and_then(|f| f.hit_test_overlay(self.win.overlay_cursor.0, self.win.overlay_cursor.1));
                if let Some(a) = hit {
                    self.dispatch(a);
                    self.win.dirty = true;
                    self.win.window.request_redraw();
                }
            }
            WindowEvent::ModifiersChanged(m) => self.win.modifiers = m.state(),
            WindowEvent::RedrawRequested | WindowEvent::Resized(_) => self.win.dirty = true,
            _ => {}
        }
        if self.win.dirty {
            self.win.window.request_redraw();
        }
    }

    fn set_hover(&mut self, hover: Option<UiAction>) {
        if self.win.ui.hovered_action != hover {
            self.win.ui.hovered_action = hover;
            self.win.dirty = true;
        }
    }

    // ---------- Clavier ----------

    fn on_key(&mut self, event: &KeyEvent) {
        if event.state != ElementState::Pressed {
            return;
        }
        let editing = self.win.ui.omnibox_open
            || self.win.ui.add_shortcut_open
            || self.win.ui.add_password_open
            || self.win.ui.find_open
            || self.win.ui.history_search_focused;
        let edit_cmd = map_edit_event(event, self.win.modifiers);
        if editing {
            // Copier / coller / couper / tout sélectionner passent AVANT les raccourcis globaux.
            if let Some(e @ (EditCmd::Copy | EditCmd::Paste | EditCmd::Cut | EditCmd::SelectAll)) = edit_cmd.clone() {
                self.apply_edit(e);
                return;
            }
        } else if edit_cmd == Some(EditCmd::Copy) {
            // Hors édition : Cmd/Ctrl+C copie l'URL de l'onglet actif.
            let url = self.win.browser.active_tab_meta().map(|t| t.url.clone()).filter(|u| !u.is_empty());
            if let Some(url) = url {
                let ok = imagine_platform::write_clipboard_text(&url);
                self.show_toast(if ok { "URL copiée" } else { "Copie indisponible" });
            }
            return;
        }
        let mut translated = None;
        if let Some(cmd) = map_shortcut_event(event, self.win.modifiers) {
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
        if self.win.ui.add_password_open {
            self.on_add_password_edit(edit);
        } else if self.win.ui.add_shortcut_open {
            self.on_add_shortcut_edit(edit);
        } else if self.win.ui.omnibox_open {
            self.on_omnibox_edit(edit);
        } else if self.win.ui.find_open {
            self.on_find_edit(edit);
        } else if self.win.ui.history_search_focused {
            self.on_history_search_edit(edit);
        }
    }

    fn run_shortcut(&mut self, cmd: ShortcutCmd) {
        let action = match cmd {
            ShortcutCmd::OpenOmnibox => UiAction::OpenOmnibox,
            ShortcutCmd::NewTab => UiAction::NewTab,
            ShortcutCmd::NewWindow => UiAction::NewWindow,
            ShortcutCmd::CloseTab => match self.win.browser.active_tab {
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
                if let Some(id) = self.win.browser.reopen_closed_tab(now_ms()) {
                    self.leave_fullscreen(true);
                    self.register_tab(id);
                    self.reset_active_tab_ui();
                }
                return;
            }
            ShortcutCmd::NextTab | ShortcutCmd::PrevTab | ShortcutCmd::LastTab => {
                let now = now_ms();
                let previous = self.win.browser.active_tab;
                match cmd {
                    ShortcutCmd::NextTab => self.win.browser.activate_next_tab(now),
                    ShortcutCmd::PrevTab => self.win.browser.activate_prev_tab(now),
                    _ => self.win.browser.activate_last_tab(now),
                };
                if self.win.browser.active_tab != previous {
                    self.leave_fullscreen(true);
                    self.reset_active_tab_ui();
                }
                return;
            }
            ShortcutCmd::FindNext | ShortcutCmd::FindPrev => {
                if !self.win.ui.find_open {
                    imagine_platform::focus_chrome(&self.win.window);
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
                self.shared.quit = true;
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
            ShortcutCmd::ActivateTab(i) => match self.win.browser.tabs.get(i) {
                Some(t) => UiAction::ActivateTab(t.id),
                None => return,
            },
            ShortcutCmd::Escape => {
                if self.win.ui.content_fullscreen {
                    self.leave_fullscreen(true);
                } else if self.shared.pointer_drag.as_ref().is_some_and(|drag| drag.window_key == self.win.key) {
                    self.shared.pointer_drag = None;
                } else if self.win.ui.context_menu.is_some() {
                    self.win.ui.close_context_menu();
                } else if self.win.ui.add_password_open {
                    self.win.ui.close_add_password();
                } else if self.win.ui.add_shortcut_open {
                    self.win.ui.close_add_shortcut();
                } else if self.win.ui.omnibox_open {
                    self.win.ui.close_omnibox();
                } else if self.win.ui.find_open {
                    self.dispatch(UiAction::CloseFindInPage);
                } else if self.win.ui.pending_password.is_some() {
                    self.win.ui.pending_password = None;
                } else if self.win.ui.menu_open {
                    self.win.ui.menu_open = false;
                } else if self.win.ui.history_search_focused {
                    self.win.ui.history_search_focused = false;
                }
                self.win.dirty = true;
                return;
            }
        };
        self.dispatch(action);
    }

    /// Zoom de l'onglet actif (WebView uniquement), borné par `BrowserState`.
    fn adjust_zoom(&mut self, delta: f64) {
        if !self.win.browser.active_tab_meta().is_some_and(|t| t.engine == EngineKind::WebView) {
            return;
        }
        if let Some(z) = self.win.browser.adjust_active_zoom(delta) {
            self.shared.tabs.with_active(&self.win.browser, |r| r.set_zoom(z));
            self.show_toast(format!("Zoom {}%", (z * 100.0).round()));
        }
    }

    fn on_omnibox_edit(&mut self, edit: EditCmd) {
        match edit {
            EditCmd::Submit | EditCmd::ShiftSubmit => self.submit_omnibox(),
            EditCmd::Copy => {
                let ok = imagine_platform::write_clipboard_text(&self.win.ui.omnibox_input);
                self.show_toast(if ok { "Copié" } else { "Copie indisponible" });
            }
            EditCmd::Up => self.win.ui.omnibox_select_prev(),
            EditCmd::Down => self.win.ui.omnibox_select_next(),
            EditCmd::Complete => {
                if self.win.ui.omnibox_apply_tab_completion() {
                    self.omnibox_refresh();
                }
            }
            EditCmd::Backspace => {
                self.win.ui.omnibox_backspace();
                self.omnibox_refresh();
            }
            EditCmd::Delete => {
                self.win.ui.omnibox_delete();
                self.omnibox_refresh();
            }
            EditCmd::Insert(s) => {
                self.win.ui.omnibox_insert_str(&s);
                self.omnibox_refresh();
            }
            EditCmd::Paste => {
                if let Some(t) = imagine_platform::read_clipboard_text() {
                    self.win.ui.omnibox_insert_str(&t.replace(['\r', '\n'], " "));
                    self.omnibox_refresh();
                }
            }
            EditCmd::SelectAll => self.win.ui.omnibox_select_all(),
            EditCmd::Cut => {
                let t = self.win.ui.omnibox_cut();
                let ok = imagine_platform::write_clipboard_text(&t);
                self.omnibox_refresh();
                self.show_toast(if ok { "Coupé" } else { "Copie indisponible" });
            }
            EditCmd::DeleteWordBackward => {
                self.win.ui.omnibox_delete_word_backward();
                self.omnibox_refresh();
            }
            EditCmd::Left => self.win.ui.omnibox_move_left(),
            EditCmd::Right => self.win.ui.omnibox_move_right(),
            EditCmd::Home => self.win.ui.omnibox_move_home(),
            EditCmd::End => self.win.ui.omnibox_move_end(),
        }
        self.win.dirty = true;
    }

    fn on_add_shortcut_edit(&mut self, edit: EditCmd) {
        match edit {
            EditCmd::Submit | EditCmd::ShiftSubmit => {
                self.dispatch(UiAction::SubmitAddShortcut);
                return;
            }
            EditCmd::Complete => self.win.ui.add_shortcut_focus_url = !self.win.ui.add_shortcut_focus_url,
            EditCmd::Copy => {
                let t = if self.win.ui.add_shortcut_focus_url { self.win.ui.add_shortcut_url.clone() } else { self.win.ui.add_shortcut_title.clone() };
                let ok = imagine_platform::write_clipboard_text(&t);
                self.show_toast(if ok { "Copié" } else { "Copie indisponible" });
            }
            EditCmd::Backspace => self.win.ui.add_shortcut_backspace(),
            EditCmd::Insert(s) => self.win.ui.add_shortcut_insert(&s),
            EditCmd::Paste => {
                if let Some(t) = imagine_platform::read_clipboard_text() {
                    self.win.ui.add_shortcut_insert(&t.replace(['\r', '\n'], " "));
                }
            }
            _ => {}
        }
        self.win.dirty = true;
    }

    fn on_add_password_edit(&mut self, edit: EditCmd) {
        match edit {
            EditCmd::Submit | EditCmd::ShiftSubmit => {
                self.dispatch(UiAction::SubmitAddPassword);
                return;
            }
            EditCmd::Complete | EditCmd::Down => self.win.ui.add_password_next_field(),
            EditCmd::Copy => {
                let t = match self.win.ui.add_password_field {
                    0 => self.win.ui.add_password_origin.clone(),
                    1 => self.win.ui.add_password_user.clone(),
                    _ => self.win.ui.add_password_secret.clone(),
                };
                let ok = imagine_platform::write_clipboard_text(&t);
                self.show_toast(if ok { "Copié" } else { "Copie indisponible" });
            }
            EditCmd::Backspace => self.win.ui.add_password_backspace(),
            EditCmd::Insert(s) => self.win.ui.add_password_insert(&s),
            EditCmd::Paste => {
                if let Some(t) = imagine_platform::read_clipboard_text() {
                    self.win.ui.add_password_insert(&t.replace(['\r', '\n'], " "));
                }
            }
            _ => {}
        }
        self.win.dirty = true;
    }

    fn find_query_changed(&mut self) {
        self.win.ui.find_results = None;
        if self.win.ui.find_query.is_empty() {
            self.shared.tabs.with_active(&self.win.browser, |r| r.clear_find_in_page());
        } else {
            let q = self.win.ui.find_query.clone();
            self.shared.tabs.with_active(&self.win.browser, |r| r.find_in_page(&q, true));
        }
        // `window.find()` peut rendre le focus natif à la WebView.
        imagine_platform::focus_chrome(&self.win.window);
        self.win.focus_chrome_pending = true;
    }

    fn on_find_edit(&mut self, edit: EditCmd) {
        match edit {
            EditCmd::Submit => self.dispatch(UiAction::FindNext),
            EditCmd::ShiftSubmit => self.dispatch(UiAction::FindPrev),
            EditCmd::Backspace => {
                self.win.ui.find_backspace();
                self.find_query_changed();
            }
            EditCmd::Insert(s) => {
                self.win.ui.find_insert(&s);
                self.find_query_changed();
            }
            EditCmd::Copy => {
                let ok = imagine_platform::write_clipboard_text(&self.win.ui.find_query);
                self.show_toast(if ok { "Copié" } else { "Copie indisponible" });
            }
            EditCmd::Cut => {
                let ok = imagine_platform::write_clipboard_text(&self.win.ui.find_query);
                self.win.ui.find_clear();
                self.find_query_changed();
                self.show_toast(if ok { "Coupé" } else { "Copie indisponible" });
            }
            EditCmd::DeleteWordBackward => {
                self.win.ui.find_delete_word_backward();
                self.find_query_changed();
            }
            EditCmd::Paste => {
                if let Some(t) = imagine_platform::read_clipboard_text() {
                    self.win.ui.find_insert(&t.replace(['\r', '\n'], " "));
                    self.find_query_changed();
                }
            }
            _ => {}
        }
        self.win.dirty = true;
    }

    fn on_history_search_edit(&mut self, edit: EditCmd) {
        match edit {
            EditCmd::Submit | EditCmd::ShiftSubmit => self.win.ui.history_search_focused = false,
            EditCmd::Backspace => self.win.ui.history_search_backspace(),
            EditCmd::Copy => {
                let ok = imagine_platform::write_clipboard_text(&self.win.ui.history_search);
                self.show_toast(if ok { "Copié" } else { "Copie indisponible" });
            }
            EditCmd::Insert(s) => self.win.ui.history_search_insert(&s),
            EditCmd::Paste => {
                if let Some(t) = imagine_platform::read_clipboard_text() {
                    self.win.ui.history_search_insert(&t.replace(['\r', '\n'], " "));
                }
            }
            _ => {}
        }
        self.win.ui.page_scroll_y = 0.0;
        self.refresh_page_data();
    }

    // ---------- Actions ----------

    fn submit_omnibox(&mut self) {
        let raw = self.win.ui.omnibox_selected_target().unwrap_or_else(|| self.win.ui.omnibox_input.clone());
        self.win.ui.close_omnibox();
        if !raw.trim().is_empty() {
            self.navigate_active(&raw);
        }
    }

    fn navigate_active(&mut self, raw: &str) {
        self.leave_fullscreen(true);
        if self.win.browser.navigate_active(raw, now_ms()).is_some() {
            self.win.ui.reader_scroll_y = 0.0;
            self.win.ui.page_scroll_y = 0.0;
            self.win.ui.find_results = None;
            self.shared.tabs.apply_navigation(&mut self.win.browser);
            if self.win.browser.active_tab_meta().is_some_and(|t| t.engine != EngineKind::Native) {
                self.win.ui.load_progress = 0.12;
                self.win.load_started_at = Some(Instant::now());
            }
        }
    }

    fn activate(&mut self, id: TabId) {
        if self.win.browser.tab(id).is_none() {
            return;
        }
        if self.win.browser.active_tab != Some(id) {
            self.leave_fullscreen(true);
        }
        let now = now_ms();
        if let Some(prev) = self.win.browser.active_tab {
            if let Some(t) = self.win.browser.tabs.iter_mut().find(|t| t.id == prev) {
                t.last_active_ms = now;
            }
        }
        if self.win.ui.find_open {
            self.dispatch(UiAction::CloseFindInPage);
        }
        if self.win.browser.activate_tab(id, now) {
            self.win.ui.page_scroll_y = 0.0;
            self.win.ui.reader_scroll_y = self.win.browser.tab(id).map_or(0.0, |t| t.scroll_y as f32);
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
            imagine_platform::focus_chrome(&self.win.window);
        }
        // Toute action choisie dans un menu contextuel (hors fond du panneau) le referme.
        if self.win.ui.context_menu.is_some() && action != UiAction::NoOp {
            self.win.ui.close_context_menu();
        }
        if !matches!(action, UiAction::FocusHistorySearch) {
            self.win.ui.history_search_focused = false;
        }
        self.dispatch_inner(action);
        self.refresh_page_data();
    }

    fn dispatch_inner(&mut self, action: UiAction) {
        let now = now_ms();
        match action {
            UiAction::ActivateTab(id) => self.activate(id),
            UiAction::CloseTab(id) => {
                if self.win.browser.tabs.len() == 1 && self.win.browser.active_tab == Some(id) {
                    self.command = Some(WindowCommand::CloseLastTab(id));
                } else {
                    self.close_tab(id, now);
                }
            }
            UiAction::NewTab => {
                self.leave_fullscreen(true);
                let id = self.win.browser.open_new_tab(now);
                self.register_tab(id);
                self.win.ui.reader_scroll_y = 0.0;
                self.win.ui.page_scroll_y = 0.0;
                self.win.ui.open_omnibox("");
                self.omnibox_refresh();
            }
            UiAction::NewWindow => {
                self.win.close_popups();
                self.command = Some(WindowCommand::Open(None));
            }
            UiAction::OpenUrlInNewWindow(url) => self.command = Some(WindowCommand::Open(Some(url))),
            UiAction::DetachTabToNewWindow(tab) => self.command = Some(WindowCommand::Detach(tab)),
            UiAction::MoveTabToWindow { tab, window_key } => {
                self.command = Some(WindowCommand::MoveTab { tab, target: window_key });
            }
            UiAction::GoBack => {
                self.leave_fullscreen(true);
                self.shared.tabs.with_active(&self.win.browser, |r| r.go_back());
            }
            UiAction::GoForward => {
                self.leave_fullscreen(true);
                self.shared.tabs.with_active(&self.win.browser, |r| r.go_forward());
            }
            UiAction::Reload => {
                self.leave_fullscreen(true);
                if !self.shared.tabs.with_active(&self.win.browser, |r| r.reload()) {
                    if let Some(id) = self.win.browser.active_tab {
                        self.win.browser.mark_tab_live(id);
                    }
                }
            }
            UiAction::OpenOmnibox | UiAction::DragCurrentUrl => {
                self.leave_fullscreen(true);
                let initial = match self.win.browser.active_tab_meta() {
                    Some(t) if InternalPage::from_url(&t.url) != Some(InternalPage::NewTab) => t.url.clone(),
                    _ => String::new(),
                };
                self.win.ui.open_omnibox(&initial);
                self.omnibox_refresh();
            }
            UiAction::CloseOmnibox => self.win.ui.close_omnibox(),
            UiAction::SelectSuggestion(i) => {
                let target = self.win.ui.omnibox_suggestions.get(i).map(|s| s.target_url.clone());
                self.win.ui.close_omnibox();
                self.destroy_overlay();
                if let Some(t) = target.filter(|t| !t.trim().is_empty()) {
                    self.navigate_active(&t);
                }
                self.win.dirty = true;
                self.win.window.request_redraw();
            }
            UiAction::OpenUrl(url) => self.navigate_active(&url),
            UiAction::OpenAddShortcut => self.win.ui.open_add_shortcut(),
            UiAction::SubmitAddShortcut => {
                let (t, u) = (self.win.ui.add_shortcut_title.clone(), self.win.ui.add_shortcut_url.clone());
                if self.win.browser.add_shortcut(&t, &u).is_some() {
                    self.save_shortcuts();
                    self.win.ui.close_add_shortcut();
                }
            }
            UiAction::CancelAddShortcut => self.win.ui.close_add_shortcut(),
            UiAction::FocusAddShortcutTitle => self.win.ui.add_shortcut_focus_url = false,
            UiAction::FocusAddShortcutUrl => self.win.ui.add_shortcut_focus_url = true,
            UiAction::RemoveShortcut(id) => {
                if self.win.browser.remove_shortcut(&id) {
                    self.save_shortcuts();
                }
            }
            UiAction::ToggleLayout => {
                self.win.browser.toggle_layout();
                self.save_settings();
            }
            UiAction::SetLayout(mode) => {
                self.win.browser.settings.layout = mode;
                self.save_settings();
            }
            UiAction::ToggleMenu => {
                if self.win.ui.menu_open {
                    self.win.ui.menu_open = false;
                } else {
                    self.win.ui.close_omnibox();
                    self.win.ui.menu_open = true;
                }
            }
            UiAction::CycleTheme => {
                self.win.browser.cycle_theme();
                self.save_settings();
            }
            UiAction::SetTheme(mode) => {
                self.win.browser.settings.theme = mode;
                self.save_settings();
            }
            UiAction::OpenInternalPage(p) => {
                self.win.ui.menu_open = false;
                let on_native = self.win.browser.active_tab_meta().is_some_and(|t| t.engine == EngineKind::Native);
                if on_native {
                    self.navigate_active(p.url());
                } else {
                    self.open_url_in_new_tab(p.url(), now);
                }
            }
            UiAction::ToggleReaderMode => {
                self.win.ui.menu_open = false;
                let Some(meta) = self.win.browser.active_tab_meta() else { return };
                let target = match meta.engine {
                    EngineKind::WebView => EngineKind::Reader,
                    EngineKind::Reader => EngineKind::WebView,
                    EngineKind::Native => return,
                };
                let id = meta.id;
                self.leave_fullscreen(true);
                if self.win.browser.switch_active_engine(target) {
                    self.shared.tabs.drop_tab(id);
                    self.win.ui.reader_scroll_y = 0.0;
                }
            }
            UiAction::HibernateTab(id) => {
                self.shared.tabs.hibernate(&mut self.win.browser, id);
            }
            UiAction::HibernateAllBackground => {
                self.command = Some(WindowCommand::HibernateBackground { notify: true });
            }
            UiAction::ToggleEcoMode => {
                let policy = &mut self.win.browser.settings.memory_policy;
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
                self.save_settings();
                if enable {
                    self.command = Some(WindowCommand::HibernateBackground { notify: false });
                }
                self.show_toast(toast);
            }
            UiAction::TogglePinTab(id) => {
                self.win.browser.toggle_pin(id);
            }
            UiAction::ToggleAdblock => {
                let s = &mut self.win.browser.settings;
                s.adblock_enabled = !s.adblock_enabled;
                self.save_settings();
            }
            UiAction::ToggleGoogleSuggestions => {
                let s = &mut self.win.browser.settings;
                s.google_suggestions_enabled = !s.google_suggestions_enabled;
                self.save_settings();
            }
            UiAction::AdjustMaxLiveWebviews(d) => {
                let p = &mut self.win.browser.settings.memory_policy;
                p.max_live_webviews = (p.max_live_webviews as i64 + i64::from(d)).clamp(1, 16) as usize;
                self.save_settings();
            }
            UiAction::WindowMinimize => self.win.window.set_minimized(true),
            UiAction::WindowMaximize => self.win.window.set_maximized(!self.win.window.is_maximized()),
            UiAction::WindowClose => self.command = Some(WindowCommand::Close),
            UiAction::NoOp => {}
            UiAction::StopLoading => {
                self.shared.tabs.with_active(&self.win.browser, |r| r.stop());
                if let Some(id) = self.win.browser.active_tab {
                    if let Some(t) = self.win.browser.tabs.iter_mut().find(|t| t.id == id) {
                        t.is_loading = false;
                    }
                }
                self.win.ui.load_progress = 0.0;
                self.win.load_started_at = None;
            }
            UiAction::StartWindowDrag => {
                let _ = self.win.window.drag_window();
            }
            UiAction::ToggleBookmark => self.toggle_bookmark(now),
            UiAction::DeleteBookmark(id) => {
                self.shared.bookmarks_changed |= self.shared.storage.remove_bookmark(id).unwrap_or(false);
            }
            UiAction::DeleteHistoryEntry(id) => {
                let _ = self.shared.storage.delete_history_entry(id);
            }
            UiAction::ClearHistory => {
                let _ = self.shared.storage.clear_history();
                self.show_toast("Historique effacé");
            }
            UiAction::FocusHistorySearch => self.win.ui.history_search_focused = true,
            UiAction::SavePendingPassword => {
                if let Some(p) = self.win.ui.pending_password.take() {
                    match self.shared.storage.save_password(&p.origin, &p.username, &p.password, now) {
                        Ok(_) => {
                            if self.win.browser.settings.sync_os_keychain {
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
            UiAction::DismissPendingPassword => self.win.ui.pending_password = None,
            UiAction::AutofillPassword(id) => self.autofill(id),
            UiAction::ToggleRevealPassword(id) => {
                if self.win.ui.revealed_password.as_ref().is_some_and(|(rid, _)| *rid == id) {
                    self.win.ui.revealed_password = None;
                } else {
                    self.win.ui.revealed_password = self.shared.storage.reveal_password(id).ok().flatten().map(|s| (id, s));
                }
            }
            UiAction::CopyPassword(id) => {
                let ok = self.shared.storage.reveal_password(id).ok().flatten().is_some_and(|s| imagine_platform::write_clipboard_text(&s));
                self.show_toast(if ok { "Mot de passe copié" } else { "Copie indisponible" });
            }
            UiAction::DeletePassword(id) => {
                let _ = self.shared.storage.delete_password(id);
                if self.win.ui.revealed_password.as_ref().is_some_and(|(rid, _)| *rid == id) {
                    self.win.ui.revealed_password = None;
                }
                self.show_toast("Mot de passe supprimé");
            }
            UiAction::OpenAddPassword => {
                let origin = self.win.browser.active_tab_meta().map(|t| origin_of(&t.url)).unwrap_or_default();
                self.win.ui.open_add_password(&origin);
            }
            UiAction::CancelAddPassword => self.win.ui.close_add_password(),
            UiAction::FocusAddPasswordField(f) => self.win.ui.add_password_field = f.min(2),
            UiAction::SubmitAddPassword => {
                let origin = self.win.ui.add_password_origin.clone();
                let user = self.win.ui.add_password_user.clone();
                let secret = std::mem::take(&mut self.win.ui.add_password_secret);
                match self.shared.storage.save_password(&origin, &user, &secret, now) {
                    Ok(_) => {
                        if self.win.browser.settings.sync_os_keychain {
                            let _ = imagine_platform::os_vault_save(&origin, &user, &secret);
                        }
                        self.win.ui.close_add_password();
                        self.show_toast("Mot de passe enregistré");
                    }
                    Err(e) => {
                        tracing::warn!("ajout du mot de passe : {e}");
                        self.win.ui.add_password_secret = secret;
                        self.show_toast("Site, identifiant et mot de passe requis");
                    }
                }
            }
            UiAction::OpenFindInPage => {
                if self.win.browser.active_tab_meta().is_some_and(|t| t.engine == EngineKind::WebView) {
                    self.leave_fullscreen(true);
                    self.win.ui.open_find();
                    self.win.focus_chrome_pending = true;
                }
            }
            UiAction::CloseFindInPage => {
                self.win.ui.close_find();
                self.shared.tabs.with_active(&self.win.browser, |r| r.clear_find_in_page());
            }
            UiAction::FindNext | UiAction::FindPrev => {
                let forward = action == UiAction::FindNext;
                let q = self.win.ui.find_query.clone();
                if !q.is_empty() {
                    self.shared.tabs.with_active(&self.win.browser, |r| r.find_in_page(&q, forward));
                    imagine_platform::focus_chrome(&self.win.window);
                }
                self.win.focus_chrome_pending = true;
            }
            UiAction::ResetZoom => {
                if self.win.browser.set_active_zoom(1.0).is_some() {
                    self.shared.tabs.with_active(&self.win.browser, |r| r.set_zoom(1.0));
                }
            }
            UiAction::DuplicateTab(id) => {
                if let Some(id) = self.win.browser.duplicate_tab(id, now) {
                    self.leave_fullscreen(true);
                    self.register_tab(id);
                    self.win.ui.reader_scroll_y = 0.0;
                    self.win.ui.page_scroll_y = 0.0;
                }
            }
            UiAction::CloseOtherTabs(id) => {
                if self.win.browser.active_tab != Some(id) && self.win.browser.tab(id).is_some() {
                    self.leave_fullscreen(true);
                }
                let closed = self.win.browser.close_other_tabs(id, now);
                for c in closed {
                    self.shared.tabs.drop_tab(c);
                    self.shared.owner.remove(&c);
                }
                self.win.ui.reader_scroll_y = 0.0;
                self.win.ui.page_scroll_y = 0.0;
            }
            UiAction::OpenUrlInNewTab(url) => {
                self.open_url_in_new_tab(&url, now);
                self.win.ui.page_scroll_y = 0.0;
            }
            UiAction::SearchGoogleInNewTab(q) => {
                self.open_url_in_new_tab(&ctxmenu::google_search_url(&q), now);
                self.win.ui.page_scroll_y = 0.0;
            }
            UiAction::CopyText(s) => {
                let ok = imagine_platform::write_clipboard_text(&s);
                self.show_toast(if ok { "Copié" } else { "Copie indisponible" });
            }
            UiAction::PasteIntoOmnibox => {
                let text = imagine_platform::read_clipboard_text().unwrap_or_default().replace(['\r', '\n'], " ");
                self.win.ui.open_omnibox(&text);
                self.win.ui.omnibox_all_selected = false;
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
                    self.shared.tabs.with_active(&self.win.browser, |r| r.paste_text(&text));
                }
                None => self.show_toast("Presse-papiers vide"),
            },
            UiAction::CloseContextMenu => self.win.ui.close_context_menu(),
            UiAction::ImportBrowserProfile(idx) => match self.win.detected_browsers.get(idx).cloned() {
                Some(b) => {
                    let rep = imagine_storage::import_browser_profile(&self.shared.storage, &b, now);
                    // L'import peut avoir écrit des favoris avant de produire un avertissement.
                    self.shared.bookmarks_changed |= b.bookmarks_path.is_some();
                    self.finish_import(rep);
                }
                None => self.show_toast("Navigateur introuvable"),
            },
            UiAction::OpenGooglePasswordManager => {
                self.open_url_in_new_tab("https://passwords.google.com/options", now);
                self.win.ui.page_scroll_y = 0.0;
                self.show_toast("Exportez en CSV sur Google, puis cliquez sur Importer CSV");
                self.win.ui.dock_toast = true;
            }
            UiAction::ImportPasswordsCsv => self.import_passwords_csv(now),
            UiAction::ImportCookiesFile => self.import_cookies_file(),
            UiAction::ToggleOsKeychainSync => {
                let s = &mut self.win.browser.settings;
                s.sync_os_keychain = !s.sync_os_keychain;
                let (on, name) = (s.sync_os_keychain, imagine_platform::os_vault_name());
                self.save_settings();
                self.show_toast(format!("Synchronisation {name} : {}", if on { "activée" } else { "désactivée" }));
            }
            UiAction::LookupOsKeychain => self.lookup_os_keychain(now),
            UiAction::ImportFromOsKeychain => self.import_from_os_keychain(now),
        }
        self.win.dirty = true;
    }

    fn toggle_bookmark(&mut self, now: u64) {
        let Some((url, title)) = self.win.browser.active_tab_meta().map(|t| (t.url.clone(), t.title.clone())) else { return };
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return;
        }
        if self.shared.storage.is_bookmarked(&url) {
            if self.shared.storage.remove_bookmark_by_url(&url).unwrap_or(false) {
                self.shared.bookmarks_changed = true;
                self.show_toast("Retiré des favoris");
            }
        } else if self.shared.storage.add_bookmark(&url, &title, None, now).is_ok() {
            self.shared.bookmarks_changed = true;
            self.show_toast("Ajouté aux favoris");
        }
    }

    fn autofill(&mut self, id: i64) {
        let user = self.win.matching_passwords
            .iter()
            .chain(self.win.passwords_cache.iter())
            .find(|m| m.id == id)
            .map(|m| m.username.clone())
            .or_else(|| self.shared.storage.list_passwords().ok()?.into_iter().find(|m| m.id == id).map(|m| m.username));
        let (Some(user), Some(secret)) = (user, self.shared.storage.reveal_password(id).ok().flatten()) else { return };
        if self.shared.tabs.with_active(&self.win.browser, |r| r.autofill_credentials(&user, &secret)) {
            self.show_toast("Identifiants remplis");
        }
    }

    // ---------- Import & Trousseau ----------

    /// Mémorise le rapport, rafraîchit les compteurs et affiche un toast récapitulatif.
    fn finish_import(&mut self, rep: ImportReport) {
        self.shared.imported_cookies_count = self.shared.storage.count_imported_cookies();
        self.show_toast(format!(
            "Import {} : {} historiques, {} favoris, {} mots de passe",
            rep.source_label, rep.history_imported, rep.bookmarks_imported, rep.passwords_imported
        ));
        self.shared.last_import_report = Some(rep);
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
        match imagine_storage::import_passwords_csv(&self.shared.storage, &txt, now) {
            Ok(n) => {
                self.shared.last_import_report = Some(ImportReport {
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
        match imagine_storage::import_cookies_content(&self.shared.storage, &txt) {
            Ok(n) => {
                self.shared.imported_cookies_count = self.shared.storage.count_imported_cookies();
                self.shared.last_import_report = Some(ImportReport {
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
        let url = self.win.browser.active_tab_meta().map(|t| t.url.clone()).unwrap_or_default();
        let origin = origin_of(&url);
        if origin.is_empty() {
            self.show_toast("Ouvrez d'abord un site web");
            return;
        }
        match imagine_platform::os_vault_lookup(&url) {
            Ok(found) if !found.is_empty() => {
                let (user, secret) = found[0].clone();
                if let Err(e) = self.shared.storage.save_password(&origin, &user, &secret, now) {
                    tracing::warn!("copie dans le coffre local : {e}");
                }
                self.shared.tabs.with_active(&self.win.browser, |r| r.autofill_credentials(&user, &secret));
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
                    .filter(|(origin, user, pass)| self.shared.storage.save_password(origin, user, pass, now).is_ok())
                    .count();
                self.shared.last_import_report = Some(ImportReport {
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
        if self.shared.imported_cookies_count == 0 || origin_of(url).is_empty() {
            return;
        }
        let host = imagine_platform::extract_host(url);
        let cookies = self.shared.storage.cookies_for_host(&host).unwrap_or_default();
        if !cookies.is_empty() {
            self.shared.tabs.with_tab(tab, |r| r.inject_cookies(&cookies));
        }
    }

    // ---------- Rendu ----------

    fn resolved_theme(&self) -> imagine_core::ResolvedTheme {
        use imagine_core::{ResolvedTheme, ThemeMode};
        match self.win.browser.settings.theme {
            ThemeMode::Light => ResolvedTheme::Light,
            ThemeMode::Dark => ResolvedTheme::Dark,
            ThemeMode::System => self.win.window.theme().map_or_else(detect_system_theme, |t| theme_from_winit(Some(t))),
        }
    }

    fn build(&self, inline: bool, w: f32, h: f32) -> FrameOutput {
        let input = RenderInput {
            browser: &self.win.browser,
            ui: &self.win.ui,
            theme: self.resolved_theme(),
            platform: PlatformChrome::current(),
            memory: self.shared.memory,
            reader_doc: self.shared.tabs.reader_doc(self.win.browser.active_tab),
            width: w,
            height: h,
            resize_inset: self.win.resize_inset(),
            inline_overlay: inline,
            overlay_opaque: self.win.overlay_opaque,
            data: imagine_ui::PageData {
                active_bookmarked: self.win.active_bookmarked,
                matching_passwords: &self.win.matching_passwords,
                history: &self.win.history_cache,
                bookmarks: &self.win.bookmarks_cache,
                passwords: &self.win.passwords_cache,
                downloads: &self.shared.downloads,
                detected_browsers: &self.win.detected_browsers,
                last_import_report: self.shared.last_import_report.as_ref(),
                imported_cookies_count: self.shared.imported_cookies_count,
                os_vault_name: imagine_platform::os_vault_name(),
            },
        };
        build_frame(&input)
    }

    fn redraw(&mut self, el: &ActiveEventLoop) -> Result<(), String> {
        self.win.dirty = false;
        let size = self.win.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return Ok(());
        }
        let scale = self.win.window.scale_factor();
        let (w, h) = ((f64::from(size.width) / scale) as f32, (f64::from(size.height) / scale) as f32);

        if self.win.ui.omnibox_open {
            let before = self.win.ui.omnibox_text_before_cursor().to_string();
            self.win.ui.omnibox_cursor_x_px = self.shared.gpu.measure_text_width(&before, 15.0, FontWeight::Regular);
        }

        // Recherche dans la page et bannière mot de passe sont dockées dans la chrome : seuls
        // l'omnibox et le menu utilisent l'overlay.
        let wants_overlay = !self.win.ui.content_fullscreen
            && (self.win.ui.omnibox_open || self.win.ui.menu_open || self.win.ui.context_menu.is_some());
        let active_is_webview = self.shared.tabs.active_is_webview(&self.win.browser);
        let use_window = wants_overlay && active_is_webview && !self.win.overlay_failed;
        let mut inline = wants_overlay && !use_window;
        let mut out = self.build(inline, w, h);

        if use_window {
            let was_opaque = self.win.overlay_opaque;
            let mut ok = match (out.overlay_rect, out.overlay_panel_rect) {
                (Some(rect), Some(panel)) => self.ensure_overlay(el, rect, panel, scale),
                _ => false,
            };
            if ok && self.win.overlay_opaque != was_opaque {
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
                self.win.overlay_failed = true;
                self.destroy_overlay();
                inline = true;
                out = self.build(inline, w, h);
            }
        } else {
            self.destroy_overlay();
        }

        // Repli inline (échec de création de la fenêtre overlay) : la WebView native couvrirait l'overlay.
        let hide = wants_overlay && active_is_webview && inline;
        let key = self.win.key;
        let owner = &self.shared.owner;
        self.shared.tabs.sync_active(
            &mut self.win.browser, &self.win.window, out.content_rect, hide, |id| owner.get(&id) == Some(&key),
        );
        // `set_bounds` sur la WebView peut lui redonner le focus : on le reprend après coup.
        if self.win.focus_chrome_pending {
            self.win.focus_chrome_pending = false;
            if self.win.ui.find_open && !self.win.ui.omnibox_open && !self.win.ui.menu_open {
                imagine_platform::focus_chrome(&self.win.window);
            }
        }

        let main_res = self.shared.gpu.render(&mut self.win.surface, &out.main_list, scale as f32);
        if let (Some(o), Some(list)) = (self.win.overlay.as_mut(), out.overlay_list.as_ref()) {
            if let Err(e) = self.shared.gpu.render(&mut o.surface, list, scale as f32) {
                tracing::warn!("rendu overlay : {e}");
            }
        }
        if self.active_page() == Some(InternalPage::Settings) && !self.win.ui.content_fullscreen {
            self.win.ui.page_scroll_y = self.win.ui.page_scroll_y.clamp(0.0, imagine_ui::pages::settings_scroll_limit(out.content_rect));
        }
        self.win.last_frame = Some(out);
        main_res.map_err(|e| e.to_string())
    }

    fn ensure_overlay(&mut self, el: &ActiveEventLoop, rect: Rect, _panel_rect: Rect, scale: f64) -> bool {
        // `rect` == `_panel_rect` quand la fenêtre est opaque (aucune marge d'ombre).
        let Ok(ip) = self.win.window.inner_position() else { return false };
        let pos = PhysicalPosition::new(
            ip.x + (f64::from(rect.x) * scale).round() as i32,
            ip.y + (f64::from(rect.y) * scale).round() as i32,
        );
        let (pw, ph) = ((f64::from(rect.width) * scale).ceil() as u32, (f64::from(rect.height) * scale).ceil() as u32);
        if let Some(o) = self.win.overlay.as_mut() {
            if o.rect != rect {
                let _ = o.window.request_inner_size(LogicalSize::new(f64::from(rect.width), f64::from(rect.height)));
                self.shared.gpu.resize_surface(&mut o.surface, pw, ph);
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
        attach_overlay_window(&self.win.window, &win);
        match self.shared.gpu.create_surface(Arc::clone(&win), true) {
            Ok(surface) if surface.transparent => {
                self.win.overlay = Some(OverlayWin { surface, window: win, rect, pos });
                self.win.window.focus_window();
                true
            }
            Ok(surface) => {
                // Pas de transparence (ex. DX12 sans DirectComposition) : on garde la fenêtre, opaque,
                // cadrée sur le panneau ; `redraw` reconstruit la frame sans marge d'ombre.
                tracing::info!("surface overlay opaque : fenêtre cadrée sur le panneau");
                self.win.overlay_opaque = true;
                self.win.overlay = Some(OverlayWin { surface, window: win, rect, pos });
                self.win.window.focus_window();
                true
            }
            Err(e) => {
                tracing::warn!("surface overlay : {e}");
                detach_overlay_window(&self.win.window, &win);
                false
            }
        }
    }

    fn destroy_overlay(&mut self) {
        let was_focused = self.win.overlay.as_ref().is_some_and(|o| o.window.has_focus());
        self.win.destroy_overlay();
        if was_focused {
            self.win.window.focus_window();
        }
    }
}

impl WinState {
    fn resize_inset(&self) -> f32 {
        if cfg!(target_os = "windows") && !self.window.is_maximized() && !self.ui.content_fullscreen && self.window.fullscreen().is_none() {
            6.0
        } else {
            0.0
        }
    }

    fn resize_direction(&self) -> Option<ResizeDirection> {
        let inset = self.resize_inset();
        if inset == 0.0 {
            return None;
        }
        let size = self.window.inner_size().to_logical::<f32>(self.window.scale_factor());
        imagine_platform::resize_direction(self.cursor.0, self.cursor.1, size.width, size.height, inset, 12.0)
    }

    fn close_popups(&mut self) {
        if self.ui.omnibox_open || self.ui.menu_open || self.ui.context_menu.is_some() {
            self.ui.close_omnibox();
            self.ui.menu_open = false;
            self.ui.close_context_menu();
            self.dirty = true;
        }
    }

    fn destroy_overlay(&mut self) {
        if let Some(o) = self.overlay.take() {
            detach_overlay_window(&self.window, &o.window);
            self.last_overlay_pos = None;
        }
    }
}
