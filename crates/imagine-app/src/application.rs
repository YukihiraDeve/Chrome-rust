//! Cycle de vie des fenêtres, routage moteur et coordination des gestes interfenêtres.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use imagine_core::{
    AppSettings, BrowserState, EngineKind, InternalPage, LayoutMode, MemoryAction, MemoryPressure,
    SplitEdge, StartupBehavior, TabId, UpdateStatus,
};
use imagine_engine::{EngineEvent, Rect};
use imagine_engine_webview::WebViewHub;
use imagine_gpu::{GpuContext, GpuSurface, ImageId};
use imagine_platform::{
    configure_main_window, install_cursor_monitor, now_ms, prefers_reduced_motion,
    prefers_reduced_transparency, sample_memory, window_native_id, CursorMonitor, UrlDragOutcome,
};
use imagine_search::OmniboxWorker;
use imagine_storage::{SavedSession, SavedWindows, Storage};
use imagine_ui::layout::TAB_BAR_H;
use imagine_ui::{counted, BookmarkDragPreview, FrameOutput, PlatformChrome, UiAction, UiState};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, Position};
use winit::event::{DeviceEvent, DeviceId, ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
use winit::window::{Window, WindowId};

#[path = "detached_pip.rs"]
mod detached_pip;

use detached_pip::{load_window_icon, DetachedPipWindow};

use super::drag::{
    bookmark_drag_offsets, bookmark_storage_index, classify_tab_drop, contains, drop_index,
    hit_window, promotes_single_tab_to_window_drag, BookmarkDrop, BookmarkDropArea, DragKind,
    LiveDetachedWindow, ScreenPoint, TabDrop, WindowBounds, HORIZONTAL_REORDER_TOP_SLACK,
};
use super::{
    prune_favicon_textures, Shared, WinState, WindowCommand, WindowContext, MEMORY_INTERVAL,
    SESSION_INTERVAL, TICK_ACTIVE, TICK_IDLE,
};
use crate::compact::IdleMotionGate;
use crate::tabs::{restore_browser_with_id_base, session_from_browser, TabManager};
use crate::updater::{
    clean_staging, spawn_apply_and_relaunch, StagedUpdate, UpdateEvent, UpdateWorker,
};
use crate::Args;

#[derive(Debug, Clone, Copy)]
pub enum UserEvent {
    GlobalCursorMoved {
        native_window_id: usize,
        x: f32,
        y: f32,
        in_bounds: bool,
    },
}

pub struct App {
    args: Args,
    proxy: EventLoopProxy<UserEvent>,
    cursor_monitor: Option<CursorMonitor>,
    cursor_monitor_active: Arc<AtomicBool>,
    cursor_monitor_compact: Arc<AtomicBool>,
    /// Inactivité de la barre URL armée : remonte (au plus tous les 100 ms) les mouvements sur la page.
    cursor_monitor_idle: Arc<AtomicBool>,
    /// Cadence des mouvements bruts relayés à l'inactivité en l'absence de moniteur natif (Windows).
    idle_motion_gate: IdleMotionGate,
    // De l'arrière vers l'avant. Les surfaces sont détruites avant le GPU partagé.
    windows: Vec<WinState>,
    detached_pip: Option<DetachedPipWindow>,
    shared: Option<Shared>,
    failed: bool,
}

enum EventTarget {
    Main,
    Overlay,
    #[cfg(target_os = "windows")]
    FloatingOverlay,
}

impl App {
    pub fn new(args: Args, proxy: EventLoopProxy<UserEvent>) -> Self {
        Self {
            args,
            proxy,
            cursor_monitor: None,
            cursor_monitor_active: Arc::new(AtomicBool::new(false)),
            cursor_monitor_compact: Arc::new(AtomicBool::new(false)),
            cursor_monitor_idle: Arc::new(AtomicBool::new(false)),
            idle_motion_gate: IdleMotionGate::default(),
            windows: Vec::new(),
            detached_pip: None,
            shared: None,
            failed: false,
        }
    }

    fn refresh_cursor_monitor_flags(&self) {
        let pointer_drag = self
            .shared
            .as_ref()
            .and_then(|shared| shared.pointer_drag.as_ref())
            .is_some_and(|drag| matches!(drag.kind, DragKind::Tab(_)));
        let mut any_transient = pointer_drag
            || self
                .windows
                .iter()
                .any(|win| win.dragging_split_divider.is_some());
        let mut any_compact = any_transient;
        let mut any_idle = false;
        for win in &self.windows {
            if win.tabs_reveal_mode() {
                any_compact = true;
                if win.is_compact_mode() {
                    any_idle |= win.compact.needs_idle_tracking();
                }
                if win
                    .compact
                    .needs_cursor_tracking(&win.ui, win.tabs_reveal_pinned())
                {
                    any_transient = true;
                }
            }
        }
        self.cursor_monitor_compact
            .store(any_compact, Ordering::Relaxed);
        self.cursor_monitor_active
            .store(any_transient, Ordering::Relaxed);
        self.cursor_monitor_idle.store(any_idle, Ordering::Relaxed);
    }

    pub fn failed(&self) -> bool {
        self.failed
    }

    fn initialize(&mut self, el: &ActiveEventLoop) -> Result<(), String> {
        let smoke = self.args.smoke_test;
        let storage = if smoke {
            Storage::open_in_memory()
        } else {
            Storage::open_default().or_else(|e| {
                tracing::warn!("stockage par défaut indisponible ({e}), repli en mémoire");
                Storage::open_in_memory()
            })
        }
        .map_err(|e| format!("stockage : {e}"))?;
        let (settings, onboarding) = startup_settings(&storage, &self.args);
        let saved = startup_session(&storage, &settings, &self.args);
        let shortcuts = storage.load_shortcuts();
        let mut sessions = saved.clone().map_or_else(Vec::new, |s| s.windows);
        let focused = saved
            .as_ref()
            .map_or(0, |s| s.focused.min(sessions.len().saturating_sub(1)));
        let first = if sessions.is_empty() {
            None
        } else {
            Some(sessions.remove(if onboarding { focused } else { 0 }))
        };
        let browser = restore_browser_with_id_base(
            first,
            settings.clone(),
            shortcuts.clone(),
            tab_id_base(1),
            now_ms(),
        );
        let window = create_window(el, None, true)?;
        let (gpu, surface) =
            GpuContext::new_with_window(Arc::clone(&window)).map_err(|e| format!("GPU : {e}"))?;

        let web_dir = storage
            .data_dir()
            .map(|d| d.join("webview"))
            .unwrap_or_else(|| std::env::temp_dir().join("imagine-webview"));
        let hub = WebViewHub::new(web_dir).with_downloads_dir(imagine_platform::downloads_dir());
        let (tx, rx) = crossbeam_channel::unbounded();
        let now = Instant::now();
        let imported_cookies_count = storage.count_imported_cookies();
        let (page_tools_tx, page_tools_rx) = crossbeam_channel::unbounded();
        // Chargement unique ; une erreur est affichée et le fichier n'est jamais réécrit.
        let mut extensions = crate::extensions::ExtensionRegistry::load(&storage);
        let mut tabs = TabManager::new(hub, tx, rx);
        tabs.set_extensions(extensions.items());
        extensions.publish_web(&storage, &mut tabs);
        self.shared = Some(Shared {
            tabs,
            owner: HashMap::new(),
            gpu,
            favicon_textures: HashMap::new(),
            storage,
            settings,
            shortcuts,
            preferences_changed: false,
            bookmarks_changed: false,
            extensions,
            extensions_changed: false,
            history_changed: false,
            bookmarks: Vec::new(),
            bookmark_folders: Vec::new(),
            omnibox: OmniboxWorker::spawn(),
            memory: sample_memory(),
            updater: UpdateWorker::new(),
            update_status: UpdateStatus::Idle,
            silent_update_check: false,
            pending_update: None,
            quit: false,
            smoke,
            next_window_key: 2,
            last_memory: now,
            last_session_save: now,
            last_saved_session: saved,
            unrestored_sessions: Vec::new(),
            downloads: Vec::new(),
            last_import_report: None,
            imported_cookies_count,
            next_download_id: 1,
            page_tools_tx,
            page_tools_rx,
            pointer_drag: None,
            native_url_drag: None,
            detached_pip: None,
        });
        let shared = self.shared.as_mut().expect("application initialisée");
        shared.reload_bookmarks();
        let mut win = WinState::new(1, window, surface, browser);
        win.sync_extensions(&shared.extensions);
        let onboarding_open = onboarding
            && try_open_startup_onboarding(|| {
                WindowContext::new(&mut win, shared).open_onboarding()
            });
        if onboarding_open {
            shared.unrestored_sessions = std::mem::take(&mut sessions);
        }
        self.register_window(win);

        let mut focus_key = 1;
        for (index, session) in sessions.into_iter().enumerate() {
            match self.make_window(el, None, Some(session.clone()), false, true) {
                Ok(win) => {
                    if !onboarding && index + 1 == focused {
                        focus_key = win.key;
                    }
                    self.register_window(win);
                }
                Err(e) => {
                    tracing::error!("restauration d’une fenêtre : {e}");
                    self.shared
                        .as_mut()
                        .expect("application initialisée")
                        .unrestored_sessions
                        .push(session);
                }
            }
        }
        let index = self.window_index(focus_key).expect("fenêtre restaurée");
        let win = self.windows.remove(index);
        self.windows.push(win);
        if let Some(url) = self.args.url.as_deref().filter(|url| {
            !onboarding_open && InternalPage::from_url(url) != Some(InternalPage::Welcome)
        }) {
            let shared = self.shared.as_mut().expect("application initialisée");
            let win = self.windows.last_mut().expect("première fenêtre");
            let mut cx = WindowContext::new(win, shared);
            cx.open_url_in_new_tab(url, now_ms());
            cx.reset_active_tab_ui();
        }

        self.sync_mascot_texture();
        for win in &self.windows {
            win.window.set_visible(true);
            win.window.request_redraw();
        }
        self.windows
            .last()
            .expect("première fenêtre")
            .window
            .focus_window();
        if !self.args.smoke_test {
            if self.cursor_monitor.is_none() {
                let proxy = self.proxy.clone();
                let active_flag = Arc::clone(&self.cursor_monitor_active);
                let compact_flag = Arc::clone(&self.cursor_monitor_compact);
                let idle_flag = Arc::clone(&self.cursor_monitor_idle);
                let last_idle_ms = AtomicU64::new(0);
                self.cursor_monitor =
                    install_cursor_monitor(move |native_window_id, x, y, in_bounds| {
                        if !compact_flag.load(Ordering::Relaxed) {
                            return;
                        }
                        let transient = active_flag.load(Ordering::Relaxed);
                        if !transient
                            && (!in_bounds || y > crate::compact::GLOBAL_CURSOR_TOP_BAND_Y)
                        {
                            // Mouvement sur la page (WebView native) : seulement pour l'inactivité,
                            // échantillonné pour ne pas inonder la boucle d'événements.
                            if !in_bounds || !idle_flag.load(Ordering::Relaxed) {
                                return;
                            }
                            let now = now_ms();
                            let last = last_idle_ms.load(Ordering::Relaxed);
                            if now.saturating_sub(last) < crate::compact::IDLE_MONITOR_SAMPLE_MS {
                                return;
                            }
                            last_idle_ms.store(now, Ordering::Relaxed);
                        }
                        let _ = proxy.send_event(UserEvent::GlobalCursorMoved {
                            native_window_id,
                            x,
                            y,
                            in_bounds,
                        });
                    });
            }
            let shared = self.shared.as_mut().expect("application initialisée");
            shared.silent_update_check = true;
            shared.updater.check_async(false);
        }
        self.refresh_cursor_monitor_flags();
        Ok(())
    }

    fn make_window(
        &mut self,
        el: &ActiveEventLoop,
        position: Option<Position>,
        session: Option<SavedSession>,
        empty: bool,
        active: bool,
    ) -> Result<WinState, String> {
        let position = position.or_else(|| {
            let parent = &self.windows.last()?.window;
            let offset = LogicalSize::new(28.0, 28.0).to_physical::<f64>(parent.scale_factor());
            Some(
                WindowBounds::of(parent)?
                    .screen(PhysicalPosition::new(offset.width, offset.height))
                    .window_position(),
            )
        });
        let shared = self.shared.as_mut().expect("application initialisée");
        let key = shared.next_window_key;
        shared.next_window_key = key.checked_add(1).ok_or("trop de fenêtres")?;
        let window = create_window(el, position, active)?;
        let surface = shared
            .gpu
            .create_surface(Arc::clone(&window), true)
            .map_err(|e| format!("GPU : {e}"))?;
        let browser = if empty {
            let mut browser = BrowserState::new_empty_with_id_base(tab_id_base(key));
            browser.settings = shared.settings.clone();
            browser.shortcuts.clone_from(&shared.shortcuts);
            browser
        } else {
            restore_browser_with_id_base(
                session,
                shared.settings.clone(),
                shared.shortcuts.clone(),
                tab_id_base(key),
                now_ms(),
            )
        };
        let mut win = WinState::new(key, window, surface, browser);
        win.sync_extensions(&shared.extensions);
        Ok(win)
    }

    fn register_window(&mut self, mut win: WinState) {
        let shared = self.shared.as_mut().expect("application initialisée");
        win.ui.update_status.clone_from(&shared.update_status);
        shared
            .owner
            .extend(win.browser.tabs.iter().map(|tab| (tab.id, win.key)));
        WindowContext::new(&mut win, shared).refresh_page_data();
        self.windows.push(win);
    }

    fn window_index(&self, key: u32) -> Option<usize> {
        self.windows.iter().position(|win| win.key == key)
    }

    /// Mouvement brut de la souris (`DeviceEvent::MouseMotion`, reçu seulement quand l'application
    /// a le focus). Sous Windows, WebView2 (HWND enfant) absorbe `CursorMoved` et aucun moniteur
    /// natif n'existe : ce relais remplace le moniteur macOS pour l'inactivité de la barre URL.
    fn on_raw_mouse_motion(&mut self, el: &ActiveEventLoop, now: Instant) {
        // Filtres sans appel système d'abord : moniteur natif, inactivité suivie, cadence.
        if self.cursor_monitor.is_some()
            || !self.cursor_monitor_idle.load(Ordering::Relaxed)
            || !self.idle_motion_gate.admit(now)
        {
            return;
        }
        let Some(screen) = imagine_platform::global_cursor_position().map(ScreenPoint::from_global)
        else {
            return;
        };
        // Fenêtre visée : la plus en avant sous le curseur (pixels physiques → points logiques).
        let bounds = self.windows.iter().rev().filter_map(|win| {
            if win.window.is_minimized() == Some(true) || win.window.is_visible() == Some(false) {
                return None;
            }
            Some((win.key, WindowBounds::of(&win.window)?))
        });
        let Some((key, (x, y))) = hit_window(bounds, screen) else {
            return;
        };
        let Some(index) = self.window_index(key) else {
            return;
        };
        let Some(shared) = self.shared.as_mut() else {
            return;
        };
        let win = &mut self.windows[index];
        // Glissements : leurs propres chemins pilotent le curseur ; inactivité hors cycle : rien.
        if shared.pointer_drag.is_some()
            || win.dragging_split_divider.is_some()
            || !win.is_compact_mode()
            || !win.compact.needs_idle_tracking()
        {
            return;
        }
        let mut cx = WindowContext::new(win, shared);
        cx.on_global_cursor(x, y, true);
        if cx.win.dirty {
            cx.win.window.request_redraw();
        }
        if let Some(command) = cx.command {
            self.execute_command(el, key, command);
        }
        self.refresh_cursor_monitor_flags();
    }

    fn bring_to_front(&mut self, index: usize) {
        for (i, win) in self.windows.iter_mut().enumerate() {
            if i != index {
                if win.ui.bookmark_popover.is_some() {
                    if let Some(shared) = self.shared.as_mut() {
                        WindowContext::new(win, shared).dismiss_popups();
                    }
                }
                win.close_popups();
                win.destroy_overlay();
                if win.dirty {
                    win.window.request_redraw();
                }
            }
        }
        if index + 1 != self.windows.len() {
            let win = self.windows.remove(index);
            self.windows.push(win);
        }
    }

    fn show_window(&mut self, index: usize) {
        self.bring_to_front(index);
        let win = self.windows.last().expect("fenêtre disponible");
        if win.window.is_visible() != Some(true) {
            win.window.set_visible(true);
        }
        if win.window.is_minimized() == Some(true) {
            win.window.set_minimized(false);
        }
        win.window.focus_window();
        win.window.request_redraw();
    }

    fn execute_command(&mut self, el: &ActiveEventLoop, source: u32, command: WindowCommand) {
        let Some(index) = self.window_index(source) else {
            return;
        };
        match command {
            WindowCommand::SaveSession => self.save_session(false),
            WindowCommand::Open { urls, private } => {
                match self.make_window(el, None, None, !urls.is_empty(), true) {
                    Ok(mut win) => {
                        win.set_private(
                            private,
                            &self
                                .shared
                                .as_ref()
                                .expect("application initialisée")
                                .extensions,
                        );
                        if private {
                            win.window.set_title("Imagine — Navigation privée");
                        }
                        let shared = self.shared.as_mut().expect("application initialisée");
                        let mut cx = WindowContext::new(&mut win, shared);
                        for url in urls {
                            cx.open_url_in_new_tab(&url, now_ms());
                        }
                        if cx.win.browser.tabs.is_empty() && cx.win.ui.onboarding.is_none() {
                            cx.open_url_in_new_tab(InternalPage::NewTab.url(), now_ms());
                        }
                        if let Some(first) = win.browser.tabs.first() {
                            win.browser.activate_tab(first.id, now_ms());
                        }
                        self.register_window(win);
                        self.show_window(self.windows.len() - 1);
                        self.save_session(false);
                    }
                    Err(e) => self.window_error(index, "Création de la fenêtre impossible", &e),
                }
            }
            WindowCommand::Close | WindowCommand::CloseLastTab(_) if self.windows.len() > 1 => {
                let was_focused = index + 1 == self.windows.len();
                self.remove_window(index);
                if was_focused {
                    self.windows
                        .last()
                        .expect("fenêtre restante")
                        .window
                        .focus_window();
                }
                self.save_session(false);
            }
            WindowCommand::Close => {
                self.save_session(true);
                self.shared.as_mut().expect("application initialisée").quit = true;
            }
            WindowCommand::CloseLastTab(tab) => {
                let shared = self.shared.as_mut().expect("application initialisée");
                let mut cx = WindowContext::new(&mut self.windows[index], shared);
                cx.close_tab(tab, now_ms());
                cx.reset_active_tab_ui();
            }
            WindowCommand::Detach(tab) => {
                self.detach_tab(el, source, tab, None, true);
            }
            WindowCommand::MoveTab { tab, target } => {
                self.move_tab_to_window(source, target, tab, None, true);
            }
            WindowCommand::HibernateBackground { notify } => {
                let shared = self.shared.as_mut().expect("application initialisée");
                let count: usize = self
                    .windows
                    .iter_mut()
                    .map(|win| WindowContext::new(win, shared).hibernate_background())
                    .sum();
                imagine_engine_webview::purge_memory_caches();
                shared.memory = sample_memory();
                if notify {
                    let mut cx = WindowContext::new(&mut self.windows[index], shared);
                    match count {
                        0 => cx.show_toast("Aucun onglet à mettre en veille"),
                        n => cx.show_success_toast(counted(
                            n,
                            "onglet mis en veille",
                            "onglets mis en veille",
                        )),
                    }
                }
            }
            WindowCommand::TogglePipDetach(tab) => {
                self.toggle_pip_detach(el, source, tab);
            }
        }
    }

    fn window_error(&mut self, index: usize, message: &str, error: &str) {
        tracing::warn!("{message} : {error}");
        let shared = self.shared.as_mut().expect("application initialisée");
        let win = &mut self.windows[index];
        WindowContext::new(win, shared).show_error_toast(message);
        win.window.request_redraw();
    }

    fn remove_window(&mut self, index: usize) {
        // Les WebViews ne doivent pas survivre à leur fenêtre parente.
        let key = self.windows[index].key;
        let win = &mut self.windows[index];
        win.destroy_overlay();
        win.destroy_floating();
        let shared = self.shared.as_mut().expect("application initialisée");
        let mut cx = WindowContext::new(win, shared);
        cx.leave_fullscreen(true);
        cx.stop_current_pip();
        for tab in &win.browser.tabs {
            shared.tabs.drop_tab(tab.id);
            shared.owner.remove(&tab.id);
        }
        // Détruit l'éventuelle fenêtre PiP dédiée APRÈS `drop_tab` de tous les onglets.
        self.drop_detached_pip_for_window(key);
        self.windows.remove(index);
        self.clear_cancelled_drag();
        self.refresh_cursor_monitor_flags();
    }

    fn detach_tab(
        &mut self,
        el: &ActiveEventLoop,
        source: u32,
        tab: TabId,
        position: Option<Position>,
        active: bool,
    ) -> Option<u32> {
        let index = self.window_index(source)?;
        self.windows[index].browser.tab(tab)?;
        let private = self.windows[index].is_private;
        let mut win = match self.make_window(el, position, None, true, active) {
            Ok(win) => win,
            Err(e) => {
                self.window_error(index, "Création de la fenêtre impossible", &e);
                return None;
            }
        };
        win.set_private(
            private,
            &self
                .shared
                .as_ref()
                .expect("application initialisée")
                .extensions,
        );
        if private {
            win.window.set_title("Imagine — Navigation privée");
        }
        let target = win.key;
        let insert_at = if active { self.windows.len() } else { index };
        self.windows.insert(insert_at, win);
        if self.move_tab_to_window(source, target, tab, None, active) {
            Some(target)
        } else {
            self.remove_window(insert_at);
            None
        }
    }

    fn detach_tab_live_window(
        &mut self,
        el: &ActiveEventLoop,
        source_key: u32,
        tab: TabId,
        screen_cursor: ScreenPoint,
    ) -> Option<LiveDetachedWindow> {
        let source = &self.windows[self.window_index(source_key)?];
        let original_index = source.browser.tabs.iter().position(|meta| meta.id == tab)?;
        let grab_point = source
            .last_frame
            .as_ref()
            .and_then(|frame| frame.tab_rects.first())
            .map_or((100.0, 18.0), |&(_, first)| {
                (
                    first.x + first.width.min(100.0) / 2.0,
                    first.y + first.height / 2.0,
                )
            });
        let bounds = WindowBounds::of(&source.window)?;
        let grab_offset = bounds.grab_offset(source.window.outer_position().ok()?, grab_point);
        let target_pos = screen_cursor.minus(grab_offset);
        let window_key = self.detach_tab(
            el,
            source_key,
            tab,
            Some(target_pos.window_position()),
            false,
        )?;
        let win = &self.windows[self.window_index(window_key)?];
        let position = target_pos.physical_position(&win.window);
        win.window.set_outer_position(Position::Physical(position));
        Some(LiveDetachedWindow {
            window_key,
            reattach_origin: Some((source_key, original_index)),
            initial_pos: target_pos,
            cursor: screen_cursor,
            current_pos: target_pos,
            target_pos,
            grab_offset,
            last_applied_pos: position,
        })
    }

    fn start_live_single_tab_window_drag(
        &mut self,
        source_key: u32,
        grab_start: (f32, f32),
        screen_cursor: ScreenPoint,
    ) -> Option<LiveDetachedWindow> {
        let source = &self.windows[self.window_index(source_key)?];
        let outer = source.window.outer_position().ok()?;
        let initial_pos = ScreenPoint::from_outer_position(outer, &source.window);
        let (outer, grab_start) = if source.window.is_maximized() {
            let first = source.last_frame.as_ref()?.tab_rects.first()?.1;
            source.window.set_maximized(false);
            let center = (
                first.x + first.width.min(100.0) / 2.0,
                first.y + first.height / 2.0,
            );
            (source.window.outer_position().ok()?, center)
        } else {
            (outer, grab_start)
        };
        let grab_offset = WindowBounds::of(&source.window)?.grab_offset(outer, grab_start);
        Some(LiveDetachedWindow::for_single_tab_window(
            source_key,
            initial_pos,
            outer,
            screen_cursor,
            grab_offset,
        ))
    }

    fn move_tab_to_window(
        &mut self,
        source: u32,
        target: u32,
        tab: TabId,
        drop_index: Option<usize>,
        activate_window: bool,
    ) -> bool {
        let (Some(from), Some(to)) = (self.window_index(source), self.window_index(target)) else {
            return false;
        };
        if from == to
            || self.windows[from].ui.onboarding.is_some()
            || self.windows[to].ui.onboarding.is_some()
            || self.windows[from].is_private != self.windows[to].is_private
            || self.windows[from].browser.tab(tab).is_none()
        {
            return false;
        }
        if self.detached_pip.as_ref().is_some_and(|d| d.tab == tab) {
            self.attach_detached_pip(false);
        }
        let shared = self.shared.as_mut().expect("application initialisée");
        if self.windows[from].browser.active_tab == Some(tab) {
            WindowContext::new(&mut self.windows[from], shared).leave_fullscreen(true);
        }
        if let Err(e) = shared.tabs.reparent_tab(tab, &self.windows[to].window) {
            self.window_error(from, "Déplacement de l’onglet impossible", &e.to_string());
            return false;
        }
        let source_win = &mut self.windows[from];
        source_win.pip_drag = None;
        let has_video = source_win.video_tabs.remove(&tab);
        let reader = source_win.reader_docs.remove(&tab);
        source_win.reader_scrolls.remove(&tab);
        source_win.ui.split_selected_tabs.retain(|&id| id != tab);
        let was_reading = source_win.compact.remove_tab(tab).unwrap_or(false);
        let now = now_ms();
        let meta = shared
            .tabs
            .detach(&mut source_win.browser, &mut source_win.ui, tab, now)
            .expect("onglet vérifié");
        let mut target_cx = WindowContext::new(&mut self.windows[to], shared);
        target_cx.leave_fullscreen(true);
        target_cx.win.browser.adopt_tab(meta, drop_index, true, now);
        if let Some(doc) = reader {
            target_cx.win.reader_docs.insert(tab, doc);
        }
        if has_video {
            target_cx.win.video_tabs.insert(tab);
        }
        if was_reading {
            target_cx.win.compact.set_tab_reading(tab, true);
        }
        target_cx.register_tab(tab);
        target_cx.reset_active_tab_ui();

        if self.windows[from].browser.tabs.is_empty() {
            self.remove_window(from);
        } else {
            let mut source_cx = WindowContext::new(&mut self.windows[from], shared);
            source_cx.reset_active_tab_ui();
            source_cx.win.window.request_redraw();
        }
        if let Some(index) = self.window_index(target) {
            if activate_window {
                self.show_window(index);
                self.save_session(false);
            } else {
                self.windows[index].window.request_redraw();
            }
        }
        true
    }

    fn save_session(&mut self, force: bool) {
        let Some(shared) = self.shared.as_mut() else {
            return;
        };
        if shared.smoke || self.windows.is_empty() {
            return;
        }
        let session = persistent_windows(
            self.windows
                .iter()
                .map(|win| (win.is_private, &win.browser)),
            &shared.unrestored_sessions,
        );
        if !force && shared.last_saved_session.as_ref() == Some(&session) {
            return;
        }
        if let Err(e) = shared.storage.save_windows_session(&session) {
            tracing::warn!("sauvegarde de la session : {e}");
        } else {
            shared.last_saved_session = Some(session);
        }
    }

    fn persist_state(&mut self) {
        self.save_session(true);
        if let Some(shared) = self.shared.as_ref().filter(|s| !s.smoke) {
            if let Err(e) = shared.storage.save_settings(&shared.settings) {
                tracing::warn!("sauvegarde des réglages : {e}");
            }
        }
    }

    fn shutdown(&mut self) {
        self.cursor_monitor = None;
        // Lors d’une mise à jour, la sauvegarde précède le lancement du script.
        if self
            .shared
            .as_ref()
            .is_some_and(|shared| shared.pending_update.is_none())
        {
            self.persist_state();
        }
        self.destroy_windows();
        if let Some(shared) = &self.shared {
            if let Err(e) = shared.storage.checkpoint() {
                tracing::warn!("checkpoint à la fermeture : {e}");
            }
        }
        self.shared = None;
    }

    fn destroy_windows(&mut self) {
        for win in &mut self.windows {
            win.destroy_overlay();
            win.destroy_floating();
            if let Some(shared) = self.shared.as_mut() {
                WindowContext::new(win, shared).stop_current_pip();
            }
        }
        if let Some(shared) = self.shared.as_mut() {
            shared.tabs.clear();
            shared.owner.clear();
            shared.detached_pip = None;
        }
        self.detached_pip = None;
        self.windows.clear();
        self.sync_favicon_textures();
        self.sync_mascot_texture();
        self.refresh_cursor_monitor_flags();
    }

    fn exit_if_requested(&mut self, el: &ActiveEventLoop) {
        if self.shared.as_ref().is_some_and(|s| s.quit) {
            self.shutdown();
            el.exit();
        }
    }

    fn sync_windows(&mut self) {
        let Some(shared) = self.shared.as_mut() else {
            return;
        };
        let preferences_changed = std::mem::take(&mut shared.preferences_changed);
        let bookmarks_changed = std::mem::take(&mut shared.bookmarks_changed);
        let history_changed = std::mem::take(&mut shared.history_changed);
        let web_error = shared.tabs.webview_hub().take_webextension_error();
        if let Some(error) = &web_error {
            shared.extensions.record_runtime_error(error.clone());
        }
        let extensions_changed = std::mem::take(&mut shared.extensions_changed);
        for win in &mut self.windows {
            win.sync_update_status(&shared.update_status);
            if let Some(error) = web_error.as_ref().filter(|_| !win.is_private) {
                win.ui.extension_status = Some(error.clone());
                win.dirty = true;
                win.window.request_redraw();
            }
            if extensions_changed {
                win.sync_extensions(&shared.extensions);
                win.window.request_redraw();
            }
            let update_preferences = preferences_changed
                && (win.browser.settings != shared.settings
                    || win.browser.shortcuts != shared.shortcuts);
            if update_preferences {
                let settings = shared.settings.clone();
                WindowContext::new(win, shared).apply_settings(&settings);
                win.browser.shortcuts.clone_from(&shared.shortcuts);
                win.apply_chrome_translucency();
            }
            if bookmarks_changed {
                WindowContext::new(win, shared).refresh_bookmark_data();
            }
            if history_changed
                && win
                    .browser
                    .active_tab_meta()
                    .is_some_and(|t| t.url == InternalPage::History.url())
            {
                WindowContext::new(win, shared).refresh_page_data();
            }
            if update_preferences || bookmarks_changed {
                win.dirty = true;
                win.window.request_redraw();
            }
        }
    }

    fn sync_mascot_texture(&mut self) {
        let Some(shared) = self.shared.as_mut() else {
            return;
        };
        let needed = self.windows.iter().any(|win| {
            mascot_needed(
                win.ui.onboarding.is_some(),
                win.wants_overlay() || win.ui.bookmark_drag.is_some(),
                &win.browser,
            )
        });
        if needed {
            if let Err(e) = shared.ensure_mascot_texture() {
                tracing::warn!("chargement de la mascotte : {e}");
            }
        } else if shared.gpu.has_image(ImageId::Mascot) {
            shared.gpu.unload_image(ImageId::Mascot);
        }
    }

    fn sync_favicon_textures(&mut self) {
        let Some(shared) = self.shared.as_mut() else {
            return;
        };
        prune_favicon_textures(&mut shared.favicon_textures, &shared.owner, |tab| {
            shared.gpu.unload_image(ImageId::Favicon(tab.0));
        });
        for win in &mut self.windows {
            if shared.sync_window_favicons(&win.browser) {
                win.dirty = true;
                win.window.request_redraw();
            }
        }
    }

    fn poll_omnibox(&mut self) {
        let Some(shared) = self.shared.as_ref() else {
            return;
        };
        while let Some(update) = shared.omnibox.try_recv() {
            let win = self.windows.iter_mut().find(|win| {
                win.ui.omnibox_open
                    && win.omnibox_request == Some(update.request_id)
                    && win.ui.omnibox_input == update.query
            });
            if let Some(win) = win {
                win.ui.omnibox_selected = win
                    .ui
                    .omnibox_selected
                    .min(update.suggestions.len().saturating_sub(1));
                let engine = win.browser.settings.search_engine;
                win.ui.omnibox_suggestions = update.suggestions;
                for suggestion in &mut win.ui.omnibox_suggestions {
                    if let Some(query) = suggestion.search_query() {
                        suggestion.target_url = engine.search_url(query);
                    }
                    if suggestion.kind == imagine_search::SuggestionKind::SearchGoogle {
                        suggestion.secondary = Some(format!("Recherche {}", engine.label()));
                    }
                }
                win.dirty = true;
                win.window.request_redraw();
            }
        }
    }

    fn route_engine_events(&mut self, el: &ActiveEventLoop) {
        while let Some((tab, event)) = self.shared.as_ref().and_then(|s| s.tabs.try_event()) {
            let Some(&key) = self.shared.as_ref().and_then(|s| s.owner.get(&tab)) else {
                continue;
            };
            if let EngineEvent::Pip(action) = event {
                if self.is_detached_pip(key, tab) && self.handle_detached_pip_action(action) {
                    self.reconcile_detached_pip();
                    continue;
                }
            }
            let title_changed = matches!(event, EngineEvent::TitleChanged { .. });
            let shared = self.shared.as_mut().expect("application initialisée");
            let Some(win) = self.windows.iter_mut().find(|win| win.key == key) else {
                continue;
            };
            let mut cx = WindowContext::new(win, shared);
            let downloads_changed = matches!(
                event,
                EngineEvent::DownloadStarted { .. } | EngineEvent::DownloadCompleted { .. }
            );
            let leaves_fullscreen = matches!(
                event,
                EngineEvent::Crashed { .. } | EngineEvent::LoadStateChanged { loading: true, .. }
            );
            let changed = cx.shared.tabs.handle_event(
                &mut cx.win.browser,
                &cx.shared.storage,
                (tab, event),
                now_ms(),
                !cx.win.is_private,
            );
            if changed
                && leaves_fullscreen
                && cx
                    .win
                    .pre_fullscreen
                    .as_ref()
                    .is_some_and(|fs| fs.tab == tab)
            {
                cx.leave_fullscreen(true);
            }
            cx.handle_effects();
            cx.win.dirty |= changed;
            if cx.win.dirty {
                cx.win.window.request_redraw();
            }
            if let Some(command) = cx.command {
                self.execute_command(el, key, command);
            }
            if title_changed && self.is_detached_pip(key, tab) {
                self.sync_detached_pip_title();
            }
            self.sync_windows();
            self.reconcile_detached_pip();
            if downloads_changed {
                for win in &mut self.windows {
                    win.dirty |= win
                        .browser
                        .active_tab_meta()
                        .is_some_and(|t| t.url == InternalPage::Downloads.url());
                }
            }
            if self.shared.as_ref().is_some_and(|s| s.quit) {
                break;
            }
        }
    }

    fn poll_page_tools(&mut self) {
        use super::page_tools::PageToolResult;
        let Some(shared) = self.shared.as_mut() else {
            return;
        };
        while let Ok(result) = shared.page_tools_rx.try_recv() {
            let key = match &result {
                PageToolResult::Source { window, .. } | PageToolResult::Message { window, .. } => {
                    *window
                }
            };
            if let Some(win) = self.windows.iter_mut().find(|win| win.key == key) {
                let mut cx = WindowContext::new(win, shared);
                match result {
                    PageToolResult::Source { html, .. } => cx.show_page_source(&html),
                    PageToolResult::Message {
                        text,
                        is_error: true,
                        ..
                    } => cx.show_error_toast(text),
                    PageToolResult::Message { text, .. } => cx.show_success_toast(text),
                }
            }
        }
    }

    fn poll_updater(&mut self) {
        while let Some(event) = self
            .shared
            .as_ref()
            .and_then(|shared| shared.updater.try_recv())
        {
            if matches!(event, UpdateEvent::ReadyToApply(_)) {
                self.persist_state();
            }
            let shared = self.shared.as_mut().expect("application initialisée");
            if matches!(event, UpdateEvent::CheckFinished { manual: false, .. }) {
                shared.silent_update_check = false;
                if shared.update_status == UpdateStatus::Checking {
                    // Une demande manuelle a été reçue pendant la vérification de démarrage.
                    shared.updater.check_async(true);
                    continue;
                }
            }
            let toast = apply_update_event(
                event,
                &mut shared.update_status,
                &mut shared.pending_update,
                &mut shared.quit,
                spawn_apply_and_relaunch,
            );
            if let (Some(message), Some(win)) = (toast, self.windows.last_mut()) {
                let mut cx = WindowContext::new(win, shared);
                match &cx.shared.update_status {
                    UpdateStatus::Error(_) => cx.show_error_toast(message),
                    UpdateStatus::UpToDate => cx.show_success_toast(message),
                    _ => cx.show_toast(message),
                }
                win.window.request_redraw();
            }
            if shared.quit {
                break;
            }
        }
    }

    fn run_memory_governor(
        shared: &mut Shared,
        windows: &mut [WinState],
        pressure: MemoryPressure,
        fresh_total_bytes: Option<u64>,
    ) {
        let actions = shared.tabs.memory_actions(
            windows.iter_mut().map(|win| &mut win.browser),
            now_ms(),
            pressure,
            shared.memory.web_subprocesses_bytes,
            fresh_total_bytes,
            &shared.settings.memory_policy,
        );
        for action in actions {
            let tab = match action {
                MemoryAction::Throttle(tab) | MemoryAction::Hibernate(tab) => tab,
            };
            if let Some(win) = shared
                .owner
                .get(&tab)
                .and_then(|key| windows.iter_mut().find(|win| win.key == *key))
            {
                win.dirty |= shared.tabs.apply_memory_action(&mut win.browser, action);
            }
        }
    }

    fn tick(&mut self, el: &ActiveEventLoop) {
        self.poll_page_tools();
        self.route_engine_events(el);
        self.poll_updater();
        self.sync_windows();
        self.reconcile_detached_pip();
        self.poll_omnibox();
        self.poll_url_drag();
        self.clear_cancelled_drag();
        let Some(shared) = self.shared.as_mut() else {
            return;
        };
        if shared.quit {
            return;
        }
        for tab in shared.tabs.poll_readers() {
            if let Some(win) = shared
                .owner
                .get(&tab)
                .and_then(|key| self.windows.iter_mut().find(|win| win.key == *key))
            {
                if let Some(doc) = shared.tabs.reader_doc(Some(tab)) {
                    win.reader_docs.insert(tab, doc.clone());
                } else {
                    win.reader_docs.remove(&tab);
                }
                win.dirty |= win.browser.visible_tabs().contains(&tab);
            }
        }
        if shared.last_memory.elapsed() >= MEMORY_INTERVAL {
            shared.last_memory = Instant::now();
            let memory = sample_memory();
            shared.memory = memory;
            // Seuil souple : Windows uniquement, sur la mesure fraîche qui vient d'être prise.
            let fresh_total = cfg!(target_os = "windows").then_some(memory.total_bytes);
            Self::run_memory_governor(shared, &mut self.windows, memory.pressure, fresh_total);
            for win in &mut self.windows {
                win.dirty |= win.refresh_accessibility_preferences();
                win.dirty |= win
                    .browser
                    .active_tab_meta()
                    .is_some_and(|t| t.url == InternalPage::Memory.url());
            }
            let under_pressure = memory.pressure != MemoryPressure::Normal;
            let mut surfaces = Vec::new();
            for win in &mut self.windows {
                if under_pressure || win.window.is_minimized() == Some(true) {
                    surfaces.push(&mut win.surface);
                    if let Some(overlay) = &mut win.overlay {
                        surfaces.push(&mut overlay.surface);
                    }
                    #[cfg(target_os = "macos")]
                    if let Some(floating) = &mut win.floating {
                        surfaces.push(&mut floating.surface);
                    }
                    #[cfg(target_os = "windows")]
                    if let Some(floating) = &mut win.floating_overlay {
                        surfaces.push(&mut floating.surface);
                    }
                }
            }
            if !surfaces.is_empty() {
                shared.gpu.trim_memory(&mut surfaces);
            }
            if under_pressure {
                imagine_engine_webview::purge_memory_caches();
            }
        }
        let mut delay = if shared.native_url_drag.is_some()
            || matches!(
                shared.update_status,
                UpdateStatus::Checking | UpdateStatus::Downloading { .. }
            ) {
            TICK_ACTIVE
        } else {
            TICK_IDLE
        };
        for win in &mut self.windows {
            delay = delay.min(WindowContext::new(win, shared).tick());
        }
        if shared.last_session_save.elapsed() >= SESSION_INTERVAL {
            shared.last_session_save = Instant::now();
            self.save_session(false);
        }
        self.reconcile_detached_pip();
        if self.detached_pip_dragging() {
            let frame_delay = self
                .detached_pip
                .as_ref()
                .and_then(|d| self.window_index(d.owner_key))
                .map_or(std::time::Duration::from_millis(16), |i| {
                    self.windows[i].frame_interval()
                });
            delay = delay.min(frame_delay);
        }
        self.refresh_cursor_monitor_flags();
        el.set_control_flow(ControlFlow::WaitUntil(Instant::now() + delay));
    }

    // ---------- Glisser-déposer ----------

    fn tab_drop(
        &self,
        source: &WinState,
        tab: TabId,
        partner: Option<TabId>,
        screen: ScreenPoint,
    ) -> Option<TabDrop> {
        let bounds = WindowBounds::of(&source.window)?;
        let point = bounds.local(screen);
        let reorder = source
            .last_frame
            .as_ref()
            .filter(|frame| {
                let bar = frame.tab_bar_rect;
                if source.browser.settings.layout == LayoutMode::Vertical {
                    bounds.hit(screen) && contains(bar, point)
                } else {
                    point.0 >= bar.x
                        && point.0 < bar.x + bar.width
                        && point.1 >= -HORIZONTAL_REORDER_TOP_SLACK
                        && point.1 < bar.y + bar.height
                }
            })
            .map(|frame| source.drop_index(frame, point, Some(tab)));
        if point.1 < 0.0 && reorder.is_some() {
            if let Some((window_key, index)) = self.tab_bar_target(source, screen, false) {
                return Some(TabDrop::Transfer { window_key, index });
            }
        }
        let can_split = !source.ui.content_fullscreen
            && partner.is_some_and(|id| {
                source.browser.tab(id).is_some()
                    && source
                        .browser
                        .split_group_for_tab(id)
                        .is_none_or(|group| group.panes.len() < 4 && !group.panes.contains(&tab))
            });
        let tab_row_bottom = source
            .last_frame
            .as_ref()
            .map_or(TAB_BAR_H, |frame| frame.tab_row_bottom);
        let local_drop = classify_tab_drop(
            bounds.logical_size(),
            can_split.then_some(source.tab_drop_content),
            tab_row_bottom,
            reorder,
            point,
        );
        if matches!(local_drop, Some(TabDrop::Reorder(_))) {
            return local_drop;
        }
        if source.modifiers.alt_key()
            && source.browser.tab(tab).is_some_and(|t| is_http_url(&t.url))
        {
            return Some(TabDrop::External);
        }
        if let Some((window_key, index)) = self.tab_bar_target(source, screen, false) {
            return Some(TabDrop::Transfer { window_key, index });
        }
        local_drop.filter(|_| source.browser.tabs.len() >= 2)
    }

    fn tab_bar_target(
        &self,
        source: &WinState,
        screen: ScreenPoint,
        detached: bool,
    ) -> Option<(u32, usize)> {
        let bounds = self.windows.iter().rev().filter_map(|win| {
            if (detached && win.key == source.key)
                || win.window.is_minimized() == Some(true)
                || win.window.is_visible() == Some(false)
            {
                return None;
            }
            Some((win.key, WindowBounds::of(&win.window)?))
        });
        let (key, point) = hit_window(bounds, screen)?;
        let target = &self.windows[self.window_index(key)?];
        let frame = target.last_frame.as_ref()?;
        if target.key == source.key
            || target.ui.content_fullscreen
            || target.window.fullscreen().is_some()
            || source.is_private != target.is_private
        {
            return None;
        }
        let width = target
            .window
            .inner_size()
            .to_logical::<f32>(target.window.scale_factor())
            .width;
        if !contains(
            tab_bar_drop_rect(frame.tab_bar_rect, frame.classic_tabs_autohide, width),
            point,
        ) {
            return None;
        }
        Some((key, target.drop_index(frame, point, None)))
    }

    fn tab_bar_edge(&self, key: u32) -> Option<(ScreenPoint, bool)> {
        let win = &self.windows[self.window_index(key)?];
        let frame = win.last_frame.as_ref()?;
        let bounds = WindowBounds::of(&win.window)?;
        let bar = tab_bar_drop_rect(
            frame.tab_bar_rect,
            frame.classic_tabs_autohide,
            bounds.logical_size().0,
        );
        let edge = bounds.screen_from_logical((bar.x + bar.width + 4.0, bar.y + bar.height + 4.0));
        Some((edge, bar.y > 0.0))
    }

    fn follow_live_detached_window(
        &self,
        live: &mut LiveDetachedWindow,
        screen: ScreenPoint,
    ) -> Option<(u32, usize)> {
        live.follow(screen);
        let win = &self.windows[self.window_index(live.window_key)?];
        let drop_at = self.tab_bar_target(win, screen, true);
        if let Some((edge, vertical)) = drop_at.and_then(|(key, _)| self.tab_bar_edge(key)) {
            // Dégage le repère de dépôt pendant que la fenêtre suit la souris.
            live.target_pos = if vertical {
                live.target_pos.right_of(edge)
            } else {
                live.target_pos.below(edge)
            };
        }
        let position = live.target_pos.physical_position(&win.window);
        live.apply_position(position, |position| {
            win.window.set_outer_position(Position::Physical(position));
        });
        drop_at
    }

    fn bookmark_drop(
        win: &WinState,
        shared: &Shared,
        preview: &BookmarkDragPreview,
    ) -> Option<BookmarkDrop> {
        let area = BookmarkDropArea::new(win.last_frame.as_ref()?, preview.surface);
        let target = area.target(preview)?;
        if let BookmarkDrop::Between(index) = target {
            bookmark_storage_index(&shared.bookmarks, area.rows, preview.bookmark_id, index)?;
        }
        Some(target)
    }

    fn update_bookmark_drag(
        &mut self,
        index: usize,
        mut preview: BookmarkDragPreview,
        point: (f32, f32),
    ) {
        let win = &mut self.windows[index];
        let shared = self.shared.as_ref().expect("application initialisée");
        preview.cursor = point;
        let target = Self::bookmark_drop(win, shared, &preview);
        if let Some(frame) = &win.last_frame {
            let area = BookmarkDropArea::new(frame, preview.surface);
            win.bookmark_anim_targets = bookmark_drag_offsets(area.rows, &preview, target);
            if win.reduced_motion {
                super::drag::advance_bookmark_offsets(
                    &mut win.ui.bookmark_anim_offsets,
                    &win.bookmark_anim_targets,
                    0.0,
                    true,
                );
            }
        }
        match target {
            Some(BookmarkDrop::Between(index)) => preview.target_index = Some(index),
            Some(BookmarkDrop::Folder(id)) => preview.target_folder_drop = Some(id),
            None => {}
        }
        if win.ui.bookmark_anim_surface != Some(preview.surface) {
            win.ui.bookmark_anim_offsets.clear();
        }
        win.ui.bookmark_anim_surface = Some(preview.surface);
        win.ui.bookmark_drag = Some(preview);
        win.dirty = true;
        win.window.request_redraw();
    }

    fn finish_bookmark_drag(
        &mut self,
        index: usize,
        mut preview: BookmarkDragPreview,
        moved: bool,
        screen: Option<ScreenPoint>,
    ) {
        let shared = self.shared.as_mut().expect("application initialisée");
        let win = &mut self.windows[index];
        let point = screen
            .and_then(|screen| WindowBounds::of(&win.window).map(|bounds| bounds.local(screen)));
        if let Some(point) = point {
            preview.cursor = point;
        }
        if !moved {
            if let Some(url) = shared
                .bookmarks
                .iter()
                .find(|b| b.id == preview.bookmark_id)
                .map(|b| b.url.clone())
            {
                let mut cx = WindowContext::new(win, shared);
                cx.dispatch(UiAction::OpenUrl(url));
                cx.win.window.request_redraw();
            }
            return;
        }
        win.ui.bookmark_drag = None;
        win.bookmark_anim_targets.clear();
        let id = preview.bookmark_id;
        let surface = preview.surface;
        let target = point.and_then(|_| Self::bookmark_drop(win, shared, &preview));
        let rows = win
            .last_frame
            .as_ref()
            .map(|frame| BookmarkDropArea::new(frame, surface).rows)
            .unwrap_or_default();
        let destination = match target {
            Some(BookmarkDrop::Folder(folder)) => Some((folder, usize::MAX)),
            Some(BookmarkDrop::Between(target)) => {
                bookmark_storage_index(&shared.bookmarks, rows, id, target)
            }
            None => None,
        };
        let mut previous: HashMap<_, _> = rows
            .iter()
            .map(|(id, rect)| {
                let (dx, dy) = if win.ui.bookmark_anim_surface == Some(surface) {
                    win.ui
                        .bookmark_anim_offsets
                        .get(id)
                        .copied()
                        .unwrap_or_default()
                } else {
                    (0.0, 0.0)
                };
                (*id, (rect.x + dx, rect.y + dy))
            })
            .collect();
        let card = preview.rect();
        previous.insert(id, (card.x, card.y));
        let mut cx = WindowContext::new(win, shared);
        if let Some((folder, target)) = destination {
            let result = cx.shared.storage.reorder_bookmark(id, folder, target);
            cx.bookmark_result(result);
        }
        // Recalcule les cases après l’écriture, y compris si le débordement ou le scroll change.
        let size = cx
            .win
            .window
            .inner_size()
            .to_logical::<f32>(cx.win.window.scale_factor());
        let next = cx.build(true, size.width, size.height);
        let area = BookmarkDropArea::new(&next, surface);
        if cx.win.reduced_motion {
            cx.win.ui.bookmark_anim_offsets.clear();
            cx.win.ui.bookmark_anim_surface = None;
            cx.win.bookmark_anim_tick = None;
        } else {
            cx.win.ui.bookmark_anim_offsets = area
                .rows
                .iter()
                .filter_map(|(id, rect)| {
                    let &(x, y) = previous.get(id)?;
                    let offset = (x - rect.x, y - rect.y);
                    (offset.0.hypot(offset.1) >= 0.4).then_some((*id, offset))
                })
                .collect();
            cx.win.ui.bookmark_anim_surface = Some(surface);
            cx.win.bookmark_anim_tick = Some(Instant::now());
        }
        cx.win.dirty = true;
        cx.win.window.request_redraw();
    }

    /// Suivi 60 Hz du curseur global pendant un drag d'onglet : WebView2 / WKWebView
    /// peuvent absorber les `CursorMoved` de la fenêtre principale.
    fn poll_drag_cursor(&mut self, el: &ActiveEventLoop) {
        let Some(shared) = self.shared.as_ref() else {
            return;
        };
        let tab_drag = shared
            .pointer_drag
            .as_ref()
            .is_some_and(|d| matches!(d.kind, DragKind::Tab(_)));
        let divider = self
            .windows
            .iter()
            .any(|w| w.dragging_split_divider.is_some());
        if !tab_drag && !divider {
            return;
        }
        if tab_drag {
            if let Some(position) = imagine_platform::global_cursor_position() {
                self.update_drag(el, ScreenPoint::from_global(position));
            }
        }
        el.set_control_flow(ControlFlow::WaitUntil(
            Instant::now() + std::time::Duration::from_millis(16),
        ));
    }

    fn update_drag(&mut self, el: &ActiveEventLoop, screen: ScreenPoint) {
        let Some(mut drag) = self.shared.as_mut().and_then(|s| s.pointer_drag.take()) else {
            return;
        };
        let Some(index) = self.window_index(drag.window_key) else {
            return;
        };
        let source = &self.windows[index];
        let Some(bounds) = WindowBounds::of(&source.window) else {
            self.shared
                .as_mut()
                .expect("application initialisée")
                .pointer_drag = Some(drag);
            return;
        };
        if !drag.record_cursor(screen) {
            self.shared
                .as_mut()
                .expect("application initialisée")
                .pointer_drag = Some(drag);
            return;
        }
        let point = bounds.local(screen);
        drag.update_distance(point);

        let mut dragging_tab = None;
        let mut drop_at = None;
        let mut split_drop = None;
        let mut native_started = false;
        if drag.moved {
            match &drag.kind {
                DragKind::Bookmark { preview, .. } => {
                    self.update_bookmark_drag(index, preview.clone(), point)
                }
                DragKind::UrlBadge { url, title } => {
                    native_started = imagine_platform::start_url_drag(&source.window, url, title);
                }
                DragKind::Tab(tab) => {
                    if drag.live_detached.is_none()
                        && promotes_single_tab_to_window_drag(
                            PlatformChrome::current(),
                            source.browser.tabs.len(),
                            source.modifiers.alt_key(),
                        )
                    {
                        drag.live_detached = self.start_live_single_tab_window_drag(
                            drag.window_key,
                            drag.start(),
                            screen,
                        );
                    }
                    if let Some(live) = drag.live_detached.as_mut() {
                        drop_at = self.follow_live_detached_window(live, screen);
                    } else {
                        let source = &self.windows[index];
                        dragging_tab = Some((source.key, *tab));
                        match self.tab_drop(source, *tab, drag.split_partner, screen) {
                            Some(TabDrop::External) => {
                                if let Some(meta) = source.browser.tab(*tab) {
                                    native_started = imagine_platform::start_url_drag(
                                        &source.window,
                                        &meta.url,
                                        &meta.title,
                                    );
                                }
                            }
                            Some(TabDrop::Reorder(to)) => {
                                drop_at = Some((source.key, to));
                                self.windows[index].dirty |=
                                    self.windows[index].browser.move_tab(*tab, to);
                            }
                            Some(TabDrop::Transfer { window_key, index }) => {
                                drop_at = Some((window_key, index));
                            }
                            Some(TabDrop::Split(edge)) => {
                                split_drop = Some((source.key, Some(edge), point));
                            }
                            Some(TabDrop::Detach) => {
                                drag.live_detached =
                                    self.detach_tab_live_window(el, drag.window_key, *tab, screen);
                                if drag.live_detached.is_some() {
                                    dragging_tab = None;
                                }
                            }
                            None => {}
                        }
                        if drag.live_detached.is_none()
                            && split_drop.is_none()
                            && dragging_tab.is_some()
                        {
                            split_drop = Some((self.windows[index].key, None, point));
                        }
                    }
                }
            }
        }
        let shared = self.shared.as_mut().expect("application initialisée");
        if native_started {
            shared.native_url_drag = Some(drag.window_key);
            self.set_drag_visuals(None, None, None);
        } else {
            shared.pointer_drag = Some(drag);
            self.set_drag_visuals(dragging_tab, drop_at, split_drop);
        }
    }

    fn finish_drag(&mut self, el: &ActiveEventLoop, screen: Option<ScreenPoint>) {
        let Some(mut drag) = self.shared.as_mut().and_then(|s| s.pointer_drag.take()) else {
            return;
        };
        self.set_drag_visuals(None, None, None);
        if let (DragKind::Tab(tab), Some(mut live)) = (&drag.kind, drag.live_detached.take()) {
            let screen = screen.unwrap_or(live.cursor);
            live.follow(screen);
            let target = self
                .window_index(live.window_key)
                .and_then(|index| self.tab_bar_target(&self.windows[index], screen, true));
            self.finish_live_drag(live, *tab, target);
            return;
        }
        let Some(index) = self.window_index(drag.window_key) else {
            return;
        };
        if let Some(point) = screen.and_then(|screen| {
            WindowBounds::of(&self.windows[index].window).map(|bounds| bounds.local(screen))
        }) {
            drag.update_distance(point);
        }
        match drag.kind {
            DragKind::Bookmark { preview, .. } => {
                self.finish_bookmark_drag(index, preview, drag.moved, screen)
            }
            DragKind::UrlBadge { .. } if !drag.moved => {
                let shared = self.shared.as_mut().expect("application initialisée");
                WindowContext::new(&mut self.windows[index], shared)
                    .dispatch(UiAction::OpenOmnibox);
            }
            DragKind::Tab(tab) => {
                let source = &self.windows[index];
                let destination = screen
                    .filter(|_| drag.moved)
                    .and_then(|screen| self.tab_drop(source, tab, drag.split_partner, screen));
                match destination {
                    Some(TabDrop::Transfer { window_key, index }) => {
                        self.move_tab_to_window(
                            drag.window_key,
                            window_key,
                            tab,
                            Some(index),
                            true,
                        );
                    }
                    Some(TabDrop::Split(edge)) => {
                        if let Some(partner) = drag.split_partner {
                            let shared = self.shared.as_mut().expect("application initialisée");
                            let mut cx = WindowContext::new(&mut self.windows[index], shared);
                            if cx.split_tab_on_edge(tab, partner, edge, true, now_ms()) {
                                self.save_session(false);
                            }
                        }
                    }
                    Some(TabDrop::Detach) => {
                        if let Some(screen) = screen {
                            if let Some(live) =
                                self.detach_tab_live_window(el, drag.window_key, tab, screen)
                            {
                                self.finish_live_drag(live, tab, None);
                            }
                        }
                    }
                    Some(TabDrop::Reorder(to)) => {
                        self.windows[index].browser.move_tab(tab, to);
                        self.activate_clicked_tab(index, tab);
                    }
                    None if !drag.moved => self.activate_clicked_tab(index, tab),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn activate_clicked_tab(&mut self, index: usize, tab: TabId) {
        let win = &mut self.windows[index];
        let shared = self.shared.as_mut().expect("application initialisée");
        let action = if win.browser.split_group_for_tab(tab).is_some() {
            UiAction::ActivateSplitPane(tab)
        } else {
            UiAction::ActivateTab(tab)
        };
        WindowContext::new(win, shared).dispatch(action);
        win.window.request_redraw();
    }

    fn finish_live_drag(
        &mut self,
        mut live: LiveDetachedWindow,
        tab: TabId,
        target: Option<(u32, usize)>,
    ) {
        if let Some((window_key, index)) = target {
            if self.move_tab_to_window(live.window_key, window_key, tab, Some(index), true) {
                return;
            }
        }
        if let Some(index) = self.window_index(live.window_key) {
            let win = &self.windows[index];
            let position = live.target_pos.physical_position(&win.window);
            live.apply_position(position, |position| {
                win.window.set_outer_position(Position::Physical(position));
            });
            self.show_window(index);
            self.save_session(false);
        }
    }

    fn set_drag_visuals(
        &mut self,
        dragging: Option<(u32, TabId)>,
        drop_at: Option<(u32, usize)>,
        split_drop: Option<(u32, Option<SplitEdge>, (f32, f32))>,
    ) {
        for win in &mut self.windows {
            let tab = dragging
                .filter(|(key, _)| *key == win.key)
                .map(|(_, tab)| tab);
            let index = drop_at
                .filter(|(key, _)| *key == win.key)
                .map(|(_, index)| index);
            let preview = split_drop.filter(|&(key, _, _)| key == win.key);
            let edge = preview.and_then(|(_, edge, _)| edge);
            let cursor = preview.map(|(_, _, cursor)| cursor);
            let preview_changed =
                win.ui.split_drop_edge != edge || win.ui.split_drop_cursor != cursor;
            let tab_changed = win.ui.dragging_tab != tab;
            let label = tab
                .and_then(|id| win.browser.tab(id))
                .map(|meta| {
                    if meta.title.trim().is_empty() {
                        meta.url.clone()
                    } else {
                        meta.title.clone()
                    }
                })
                .filter(|_| cursor.is_some());
            if win.ui.split_drop_label != label {
                win.ui.split_drop_label = label;
                win.dirty = true;
            }
            if preview_changed || tab_changed || win.ui.tab_drop_index != index {
                win.ui.split_drop_edge = edge;
                win.ui.split_drop_cursor = cursor;
                win.ui.dragging_tab = tab;
                win.ui.tab_drop_index = index;
                if tab_changed {
                    win.tick_compact(Instant::now());
                }
                win.dirty = true;
                win.window.request_redraw();
            }
        }
    }

    fn clear_cancelled_drag(&mut self) {
        let Some(shared) = self.shared.as_mut() else {
            return;
        };
        let invalid = shared.pointer_drag.as_ref().is_some_and(|drag| {
            if drag.cancelled {
                return true;
            }
            let Some(source) = self.windows.iter().find(|win| win.key == drag.window_key) else {
                return true;
            };
            if source.ui.content_fullscreen {
                return true;
            }
            match (&drag.kind, &drag.live_detached) {
                (DragKind::Tab(tab), Some(live)) => self
                    .windows
                    .iter()
                    .find(|win| win.key == live.window_key)
                    .is_none_or(|win| {
                        win.browser.active_tab != Some(*tab) || win.ui.content_fullscreen
                    }),
                (DragKind::Tab(tab), None) => {
                    source.browser.tab(*tab).is_none()
                        || source.browser.active_tab != drag.source_active_tab
                }
                (DragKind::Bookmark { tab, preview }, _) => {
                    source.browser.active_tab != *tab
                        || source.wants_overlay()
                        || !shared.bookmarks.iter().any(|b| b.id == preview.bookmark_id)
                }
                _ => false,
            }
        });
        if invalid {
            let drag = shared.pointer_drag.take().expect("glissement actif");
            if let (DragKind::Tab(tab), Some(mut live)) = (drag.kind, drag.live_detached) {
                let target = live
                    .cancel()
                    .filter(|(key, _)| self.window_index(*key).is_some());
                self.finish_live_drag(live, tab, target);
            }
        }
        if self
            .shared
            .as_ref()
            .is_some_and(|s| s.pointer_drag.is_none())
        {
            self.set_drag_visuals(None, None, None);
            for win in &mut self.windows {
                win.cancel_bookmark_drag();
            }
        }
    }

    fn poll_url_drag(&mut self) {
        while let Some(outcome) = imagine_platform::poll_url_drag_result() {
            let Some(shared) = self.shared.as_mut() else {
                return;
            };
            let source = shared.native_url_drag.take();
            shared.pointer_drag = None;
            if outcome == UrlDragOutcome::Accepted {
                let index = source
                    .and_then(|key| self.window_index(key))
                    .or_else(|| self.windows.len().checked_sub(1));
                if let Some(index) = index {
                    let shared = self.shared.as_mut().expect("application initialisée");
                    WindowContext::new(&mut self.windows[index], shared)
                        .show_success_toast("Page envoyée");
                }
            }
            self.set_drag_visuals(None, None, None);
        }
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn user_event(&mut self, el: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::GlobalCursorMoved {
                native_window_id,
                x,
                y,
                in_bounds,
            } => {
                let Some(win) = self
                    .windows
                    .iter_mut()
                    .find(|w| w.native_id == native_window_id)
                else {
                    return;
                };
                let key = win.key;
                let mut screen = None;
                let mut command = None;
                if let Some(shared) = self.shared.as_mut() {
                    if let Some(drag) = shared.pointer_drag.as_ref().filter(|drag| {
                        drag.window_key == key && matches!(drag.kind, DragKind::Tab(_))
                    }) {
                        screen = if drag.live_detached.is_some() {
                            imagine_platform::global_cursor_position().map(ScreenPoint::from_global)
                        } else {
                            // Même repère que CursorMoved, y compris au-dessus de la WebView.
                            WindowBounds::of(&win.window)
                                .map(|bounds| bounds.screen_from_logical((x, y)))
                        };
                    }
                    let mut cx = WindowContext::new(win, shared);
                    if cx.win.dragging_split_divider.is_some() {
                        cx.win.cursor = (x, y);
                        cx.update_split_divider_drag();
                    } else {
                        cx.on_global_cursor(x, y, in_bounds);
                    }
                    if cx.win.dirty {
                        cx.win.window.request_redraw();
                    }
                    command = cx.command;
                }
                if let Some(command) = command {
                    self.execute_command(el, key, command);
                }
                if let Some(screen) = screen {
                    self.update_drag(el, screen);
                }
                self.refresh_cursor_monitor_flags();
            }
        }
    }

    fn device_event(&mut self, el: &ActiveEventLoop, _device: DeviceId, event: DeviceEvent) {
        if matches!(event, DeviceEvent::MouseMotion { .. }) {
            self.on_raw_mouse_motion(el, Instant::now());
        }
    }

    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.shared.is_some() {
            return;
        }
        if let Err(e) = self.initialize(el) {
            eprintln!("initialisation impossible : {e}");
            if self.args.smoke_test {
                println!("SMOKE_TEST_FAIL {e}");
            }
            self.failed = true;
            el.exit();
            return;
        }
        if self.args.smoke_test {
            let shared = self.shared.as_mut().expect("application initialisée");
            let win = self.windows.last_mut().expect("première fenêtre");
            if let Err(e) = WindowContext::new(win, shared).run_smoke(el) {
                println!("SMOKE_TEST_FAIL {e}");
                self.failed = true;
            }
            shared.quit = true;
        }
        self.exit_if_requested(el);
    }

    fn window_event(&mut self, el: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if matches!(event, WindowEvent::RedrawRequested) {
            // Une transition WebKit peut coïncider avec un redimensionnement de la fenêtre.
            self.route_engine_events(el);
            self.exit_if_requested(el);
        }
        if self.is_detached_pip_window(id) {
            self.detached_pip_event(event);
            self.reconcile_detached_pip();
            self.exit_if_requested(el);
            return;
        }
        let found = self.windows.iter().enumerate().find_map(|(i, win)| {
            if win.window.id() == id {
                Some((i, EventTarget::Main))
            } else if win.overlay.as_ref().is_some_and(|o| o.window.id() == id) {
                Some((i, EventTarget::Overlay))
            } else {
                #[cfg(target_os = "windows")]
                if win
                    .floating_overlay
                    .as_ref()
                    .is_some_and(|f| f.window.id() == id)
                {
                    return Some((i, EventTarget::FloatingOverlay));
                }
                None
            }
        });
        let Some((mut index, target)) = found else {
            return;
        };
        let key = self.windows[index].key;
        let main_like = !matches!(target, EventTarget::Overlay);
        let other_windows = if matches!(
            event,
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Right,
                ..
            }
        ) && main_like
        {
            self.windows
                .iter()
                .rev()
                .filter(|win| {
                    win.key != key
                        && win.ui.onboarding.is_none()
                        && win.is_private == self.windows[index].is_private
                })
                .map(|win| (win.key, win.display_title()))
                .collect()
        } else {
            Vec::new()
        };

        let cursor_moved = match event {
            WindowEvent::CursorMoved { position, .. } => Some(position),
            _ => None,
        };
        let left_pressed = matches!(
            event,
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            }
        );
        let left_released = matches!(
            event,
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            }
        );
        let focused = matches!(event, WindowEvent::Focused(true));
        if left_pressed {
            if let Some(drag) = self.shared.as_mut().and_then(|s| s.pointer_drag.as_mut()) {
                drag.cancelled = true;
                self.clear_cancelled_drag();
                let Some(next) = self.window_index(key) else {
                    return;
                };
                index = next;
            }
        }
        let Some(shared) = self.shared.as_mut() else {
            return;
        };
        let win = &mut self.windows[index];
        let mut cx = WindowContext::new(win, shared);
        match target {
            EventTarget::Main => cx.main_event(el, event, &other_windows),
            EventTarget::Overlay => cx.overlay_event(event),
            #[cfg(target_os = "windows")]
            EventTarget::FloatingOverlay => cx.floating_overlay_event(event, &other_windows),
        }
        let command = cx.command;
        let created_webview = cx.created_webview;
        let local = |(x, y): (f32, f32), window: &Window| {
            let scale = window.scale_factor();
            PhysicalPosition::new(f64::from(x) * scale, f64::from(y) * scale)
        };
        let screen = shared.pointer_drag.as_ref().and_then(|drag| {
            if left_released && drag.window_key == key && matches!(drag.kind, DragKind::Tab(_)) {
                if let Some(position) = imagine_platform::global_cursor_position() {
                    return Some(ScreenPoint::from_global(position));
                }
            }
            if let Some(position) = cursor_moved.filter(|_| !main_like) {
                if drag.window_key != key
                    || drag.live_detached.is_some()
                    || !matches!(drag.kind, DragKind::Tab(_))
                {
                    return None;
                }
                return WindowBounds::of(&win.overlay.as_ref()?.window)
                    .map(|bounds| bounds.screen(position));
            }
            if drag.live_detached.is_some() {
                if !main_like
                    || drag.window_key != key
                    || (cursor_moved.is_none() && !left_released)
                {
                    return None;
                }
                // La fenêtre qui capture la souris peut elle-même changer de position.
                if let Some(position) = imagine_platform::global_cursor_position() {
                    return Some(ScreenPoint::from_global(position));
                }
            }
            cursor_moved
                .or_else(|| (main_like && left_released).then(|| local(win.cursor, &win.window)))
                .and_then(|p| WindowBounds::of(&win.window).map(|bounds| bounds.screen(p)))
                .or_else(|| {
                    if main_like || !left_released {
                        return None;
                    }
                    let overlay = &win.overlay.as_ref()?.window;
                    let position = win.last_overlay_pos?;
                    WindowBounds::of(overlay).map(|bounds| bounds.screen(position))
                })
        });

        if created_webview {
            let visible = self
                .windows
                .iter()
                .map(|win| win.browser.visible_tabs().len())
                .sum::<usize>();
            let max_live = shared
                .settings
                .memory_policy
                .max_live_webviews
                .max(visible + 1);
            if shared.tabs.live_webview_count() > max_live {
                // Le dépassement du budget respecte la grâce, indépendamment de la pression OS.
                Self::run_memory_governor(shared, &mut self.windows, MemoryPressure::Normal, None);
            }
        }
        if focused || left_pressed {
            self.bring_to_front(index);
        }
        if let Some(command) = command {
            self.execute_command(el, key, command);
        }
        self.clear_cancelled_drag();
        if left_released {
            self.finish_drag(el, screen);
        } else if let Some(screen) = screen.filter(|_| {
            self.shared
                .as_ref()
                .is_some_and(|s| s.pointer_drag.is_some())
        }) {
            self.update_drag(el, screen);
        }
        self.sync_windows();
        self.reconcile_detached_pip();
        self.poll_omnibox();
        self.sync_mascot_texture();
        self.refresh_cursor_monitor_flags();
        self.exit_if_requested(el);
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        if self.shared.as_ref().is_some_and(|s| !s.smoke) {
            self.tick(el);
        }
        self.poll_drag_cursor(el);
        self.sync_favicon_textures();
        self.sync_mascot_texture();
        self.exit_if_requested(el);
    }

    fn exiting(&mut self, _el: &ActiveEventLoop) {
        self.shutdown();
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.destroy_windows();
    }
}

fn apply_update_event(
    event: UpdateEvent,
    status: &mut UpdateStatus,
    pending_update: &mut Option<StagedUpdate>,
    quit: &mut bool,
    spawn_update: impl FnOnce(&StagedUpdate) -> Result<(), String>,
) -> Option<String> {
    use crate::updater::{is_newer_version, CURRENT_VERSION};

    let (next_status, toast) = match event {
        UpdateEvent::CheckFinished { .. }
            if matches!(
                status,
                UpdateStatus::Downloading { .. } | UpdateStatus::Installing { .. }
            ) =>
        {
            return None;
        }
        UpdateEvent::CheckFinished { manual, result } => match result {
            Ok(Some(update)) if is_newer_version(CURRENT_VERSION, &update.version) => {
                let toast = manual.then(|| format!("Mise à jour v{} disponible", update.version));
                (UpdateStatus::Available(update), toast)
            }
            Ok(_) => (
                UpdateStatus::UpToDate,
                manual.then(|| "Imagine est à jour.".into()),
            ),
            Err(e) if manual => (UpdateStatus::Error(e.clone()), Some(e)),
            Err(e) => {
                tracing::debug!("vérification mise à jour ignorée : {e}");
                return None;
            }
        },
        UpdateEvent::InstallFailed(e) => (UpdateStatus::Error(e.clone()), Some(e)),
        UpdateEvent::DownloadProgress {
            version,
            progress_pct,
        } => (
            UpdateStatus::Downloading {
                version,
                progress_pct,
            },
            None,
        ),
        UpdateEvent::ReadyToApply(staged) => match spawn_update(&staged) {
            Ok(()) => {
                *status = UpdateStatus::Installing {
                    version: staged.version.clone(),
                };
                *pending_update = Some(staged);
                *quit = true;
                return None;
            }
            Err(error) => {
                clean_staging(&staged.staging_dir);
                (UpdateStatus::Error(error.clone()), Some(error))
            }
        },
    };
    *status = next_status;
    toast
}

fn mascot_needed(onboarding: bool, overlay_open: bool, browser: &BrowserState) -> bool {
    onboarding
        || overlay_open
        || browser
            .tabs
            .iter()
            .any(|tab| tab.engine == EngineKind::Native)
}

fn persistent_windows<'a>(
    windows: impl Iterator<Item = (bool, &'a BrowserState)>,
    unrestored: &[SavedSession],
) -> SavedWindows {
    let mut windows: Vec<_> = windows
        .filter(|(private, _)| !private)
        .map(|(_, browser)| session_from_browser(browser))
        .collect();
    let focused = windows.len().saturating_sub(1);
    windows.extend_from_slice(unrestored);
    SavedWindows {
        version: 1,
        windows,
        focused,
    }
}

fn tab_id_base(key: u32) -> u64 {
    (u64::from(key) << 32) | 1
}

fn is_http_url(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

fn create_window(
    el: &ActiveEventLoop,
    position: Option<Position>,
    active: bool,
) -> Result<Arc<Window>, String> {
    let icon = load_window_icon();
    let attrs = Window::default_attributes()
        .with_title("Imagine")
        .with_window_icon(icon)
        .with_inner_size(LogicalSize::new(1280.0, 820.0))
        .with_min_inner_size(LogicalSize::new(240.0, 180.0))
        .with_resizable(true)
        .with_decorations(cfg!(target_os = "macos"))
        .with_transparent(cfg!(target_os = "macos"))
        .with_visible(false);
    // AppKit la mettrait au premier plan avec le focus si on appelait set_visible ensuite.
    let attrs = if active {
        attrs
    } else {
        attrs.with_active(false).with_visible(true)
    };
    #[cfg(target_os = "windows")]
    let attrs = {
        use winit::platform::windows::WindowAttributesExtWindows;
        attrs
            .with_undecorated_shadow(true)
            .with_no_redirection_bitmap(true)
    };
    let attrs = if let Some(position) = position {
        attrs.with_position(position)
    } else {
        attrs
    };
    let window = Arc::new(
        el.create_window(attrs)
            .map_err(|e| format!("fenêtre : {e}"))?,
    );
    configure_main_window(&window);
    Ok(window)
}

impl WinState {
    fn new(key: u32, window: Arc<Window>, surface: GpuSurface, browser: BrowserState) -> Self {
        let window_fullscreen = window.fullscreen().is_some();
        let native_id = window_native_id(&window);
        let now = Instant::now();
        let mut ui = UiState {
            reduce_transparency: prefers_reduced_transparency(),
            ..UiState::default()
        };
        let mut compact = crate::compact::CompactController::new(now);
        compact.on_layout_changed(
            &mut ui,
            browser.settings.layout == LayoutMode::Compact,
            browser.settings.compact_tabs_pinned,
            false,
            now,
            true,
        );
        let reduced_motion = prefers_reduced_motion();
        let motion_channels = super::MotionChannels::from_state(&browser, &ui);
        let mut win = Self {
            key,
            native_id,
            is_private: false,
            pending_webextension: None,
            overlay: None,
            #[cfg(target_os = "macos")]
            floating: None,
            #[cfg(target_os = "windows")]
            floating_overlay: None,
            floating_failed: false,
            surface,
            chrome_backdrop_supported: false,
            window,
            browser,
            ui,
            compact,
            reduced_motion,
            motion: Default::default(),
            motion_channels,
            pip_drag: None,
            dragging_opacity_slider: None,
            split_anim: Default::default(),
            split_transition: None,
            dragging_split_divider: None,
            last_divider_click: None,
            divider_drag_origin: (0.0, 0.0),
            reader_docs: Default::default(),
            reader_scrolls: Default::default(),
            frame_tab: None,
            tab_drop_content: Default::default(),
            video_tabs: Default::default(),
            modifiers: Default::default(),
            cursor: (0.0, 0.0),
            cursor_in_window: true,
            resize_edge_hover: false,
            title_bar_click: None,
            overlay_cursor: (0.0, 0.0),
            last_overlay_pos: None,
            last_frame: None,
            dirty: true,
            focus_chrome_pending: false,
            load_tracker: Default::default(),
            focus_origin: None,
            pending_focus_restore: None,
            hover_tooltip_deadline: None,
            hover_tooltip_action: None,
            overlay_failed: false,
            overlay_opaque: false,
            omnibox_request: None,
            pre_fullscreen: None,
            window_fullscreen,
            #[cfg(target_os = "windows")]
            maximize_on_fullscreen_exit: false,
            active_bookmarked: false,
            matching_passwords: Vec::new(),
            history_cache: Vec::new(),
            passwords_cache: Vec::new(),
            detected_browsers: Vec::new(),
            detected_scanned: false,
            toast_until: None,
            confirmation_opened_at: None,
            bookmark_anim_targets: HashMap::new(),
            bookmark_anim_tick: None,
        };
        win.apply_chrome_translucency();
        win
    }

    fn display_title(&self) -> String {
        self.browser.active_tab_meta().map_or_else(
            || "Imagine".into(),
            |t| {
                if t.title.trim().is_empty() {
                    t.url.clone()
                } else {
                    t.title.clone()
                }
            },
        )
    }

    fn drop_index(&self, frame: &FrameOutput, point: (f32, f32), dragged: Option<TabId>) -> usize {
        // La barre horizontale touche le haut de la fenêtre. La liste verticale commence sous les raccourcis.
        let vertical = frame.tab_bar_rect.y > 0.0;
        drop_index(&self.browser, &frame.tab_rects, point, vertical, dragged)
    }
}

fn tab_bar_drop_rect(tab_bar: Rect, classic_tabs_autohide: bool, width: f32) -> Rect {
    if classic_tabs_autohide {
        Rect {
            x: 0.0,
            y: 0.0,
            width,
            height: TAB_BAR_H,
        }
    } else {
        tab_bar
    }
}

fn startup_settings(storage: &Storage, args: &Args) -> (AppSettings, bool) {
    let mut settings = storage.load_settings();
    let has_saved_settings = storage.has_saved_settings();
    let onboarding = args.opens_onboarding(has_saved_settings, settings.onboarding_completed);
    if onboarding && !has_saved_settings {
        settings.onboarding_completed = false;
    }
    (settings, onboarding)
}

fn startup_session(storage: &Storage, settings: &AppSettings, args: &Args) -> Option<SavedWindows> {
    if !args.smoke_test
        && (settings.startup_behavior == StartupBehavior::RestoreSession || args.restore_session)
    {
        storage.load_windows_session()
    } else {
        None
    }
}

fn try_open_startup_onboarding(open: impl FnOnce() -> Result<(), String>) -> bool {
    if let Err(e) = open() {
        tracing::warn!("chargement de l’assistant : {e}");
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::onboarding::save_onboarding_completion;
    use imagine_core::{AvailableUpdate, ThemeMode};

    #[test]
    fn classic_autohide_tab_drop_uses_the_full_top_band_during_animation() {
        let width = 800.0;
        let bar = Rect {
            x: 80.0,
            y: 0.0,
            width: 650.0,
            height: TAB_BAR_H,
        };
        for animated in [
            Rect::default(),
            Rect {
                y: -TAB_BAR_H / 2.0,
                ..bar
            },
            bar,
        ] {
            let drop_rect = tab_bar_drop_rect(animated, true, width);
            assert!(contains(drop_rect, (0.0, 0.0)));
            assert!(contains(drop_rect, (width - 1.0, TAB_BAR_H - 1.0)));
            for point in [(-1.0, 0.0), (width, 0.0), (300.0, -1.0), (300.0, TAB_BAR_H)] {
                assert!(!contains(drop_rect, point), "{point:?}");
            }
        }
        assert_eq!(tab_bar_drop_rect(bar, false, width), bar);
    }

    fn update_offer(version: &str) -> AvailableUpdate {
        AvailableUpdate {
            version: version.into(),
            tag: format!("v{version}"),
            release_url: String::new(),
            asset_name: String::new(),
            download_url: String::new(),
            checksum_url: String::new(),
            asset_size: None,
        }
    }

    #[test]
    fn update_checks_set_status_but_only_show_toasts_when_manual() {
        let update = update_offer("2.0.0");
        for manual in [false, true] {
            let initial_status = if manual {
                UpdateStatus::Checking
            } else {
                UpdateStatus::Idle
            };
            for (result, expected_status, expected_toast) in [
                (
                    Ok(Some(update.clone())),
                    UpdateStatus::Available(update.clone()),
                    manual.then_some("Mise à jour v2.0.0 disponible"),
                ),
                (
                    Ok(None),
                    UpdateStatus::UpToDate,
                    manual.then_some("Imagine est à jour."),
                ),
                (
                    Err("Hors ligne".into()),
                    if manual {
                        UpdateStatus::Error("Hors ligne".into())
                    } else {
                        UpdateStatus::Idle
                    },
                    manual.then_some("Hors ligne"),
                ),
            ] {
                let mut status = initial_status.clone();
                let mut pending = None;
                let mut quit = false;
                let toast = apply_update_event(
                    UpdateEvent::CheckFinished { manual, result },
                    &mut status,
                    &mut pending,
                    &mut quit,
                    |_| unreachable!(),
                );
                assert_eq!(status, expected_status);
                assert_eq!(toast.as_deref(), expected_toast);
                assert!(pending.is_none() && !quit);
            }
        }
    }

    #[test]
    fn update_check_clears_the_installed_release_and_can_offer_a_newer_release() {
        use crate::updater::{parse_latest_release_for_platform, parse_semver, CURRENT_VERSION};

        let release = |version: &str, installed: &str| {
            let asset = |name: String| {
                let url = format!(
                    "https://github.com/YukihiraDeve/Chrome-rust/releases/download/v{version}/{name}"
                );
                serde_json::json!({ "name": name, "browser_download_url": url })
            };
            let name = format!("Imagine-{version}-windows-x64.exe");
            let json = serde_json::json!({
                "tag_name": format!("v{version}"),
                "draft": false,
                "prerelease": false,
                "assets": [asset(name.clone()), asset(format!("{name}.sha256"))],
            });
            parse_latest_release_for_platform(&json.to_string(), installed, "windows", "x86_64")
        };
        let previous_offer = release("0.5.8", "0.3.3").unwrap().unwrap();
        let newer_version = format!("{}.0.0", parse_semver(CURRENT_VERSION).unwrap().0 + 1);
        let newer_offer = release(&newer_version, CURRENT_VERSION).unwrap().unwrap();
        let mut status = UpdateStatus::Available(previous_offer);
        let mut pending = None;
        let mut quit = false;

        for (result, expected_status) in [
            (release("0.5.8", CURRENT_VERSION), UpdateStatus::UpToDate),
            (
                Ok(Some(newer_offer.clone())),
                UpdateStatus::Available(newer_offer),
            ),
        ] {
            let toast = apply_update_event(
                UpdateEvent::CheckFinished {
                    manual: false,
                    result,
                },
                &mut status,
                &mut pending,
                &mut quit,
                |_| unreachable!(),
            );
            assert_eq!(status, expected_status);
            assert!(toast.is_none());
            assert!(pending.is_none() && !quit);
        }
    }

    #[test]
    fn update_checks_reject_stale_offers_and_keep_the_existing_offer_when_offline() {
        use crate::updater::CURRENT_VERSION;

        let offer = UpdateStatus::Available(update_offer(CURRENT_VERSION));
        for (manual, result, expected_status, expected_toast) in [
            (false, Err("Hors ligne".into()), offer.clone(), None),
            (
                false,
                Ok(Some(update_offer(CURRENT_VERSION))),
                UpdateStatus::UpToDate,
                None,
            ),
            (
                true,
                Ok(Some(update_offer("0.3.3"))),
                UpdateStatus::UpToDate,
                Some("Imagine est à jour."),
            ),
        ] {
            let mut status = offer.clone();
            let mut pending = None;
            let mut quit = false;
            let toast = apply_update_event(
                UpdateEvent::CheckFinished { manual, result },
                &mut status,
                &mut pending,
                &mut quit,
                |_| unreachable!(),
            );
            assert_eq!(status, expected_status);
            assert_eq!(toast.as_deref(), expected_toast);
            assert!(pending.is_none() && !quit);
        }
    }

    #[test]
    fn update_checks_do_not_replace_download_or_installation_status() {
        let update = update_offer("2.0.0");
        for initial_status in [
            UpdateStatus::Downloading {
                version: update.version.clone(),
                progress_pct: Some(50),
            },
            UpdateStatus::Installing {
                version: update.version.clone(),
            },
        ] {
            for manual in [false, true] {
                for result in [Ok(None), Ok(Some(update.clone())), Err("Hors ligne".into())] {
                    let mut status = initial_status.clone();
                    let mut pending = None;
                    let mut quit = false;
                    let toast = apply_update_event(
                        UpdateEvent::CheckFinished { manual, result },
                        &mut status,
                        &mut pending,
                        &mut quit,
                        |_| unreachable!(),
                    );
                    assert_eq!(status, initial_status);
                    assert!(toast.is_none());
                    assert!(pending.is_none() && !quit);
                }
            }
        }
    }

    #[test]
    fn verified_update_requests_shutdown_after_spawning_the_helper() {
        let version = "2.0.0".to_string();
        let mut status = UpdateStatus::Downloading {
            version: version.clone(),
            progress_pct: Some(0),
        };
        let mut pending = None;
        let mut quit = false;
        for progress_pct in [None, Some(42), Some(100)] {
            let toast = apply_update_event(
                UpdateEvent::DownloadProgress {
                    version: version.clone(),
                    progress_pct,
                },
                &mut status,
                &mut pending,
                &mut quit,
                |_| unreachable!(),
            );
            assert_eq!(
                status,
                UpdateStatus::Downloading {
                    version: version.clone(),
                    progress_pct
                }
            );
            assert!(toast.is_none() && pending.is_none() && !quit);
        }

        let staging_dir = std::path::PathBuf::from("staging");
        let payload_path = staging_dir.join("Imagine.dmg");
        let toast = apply_update_event(
            UpdateEvent::ReadyToApply(StagedUpdate {
                version: version.clone(),
                staging_dir: staging_dir.clone(),
                payload_path: payload_path.clone(),
            }),
            &mut status,
            &mut pending,
            &mut quit,
            |staged| {
                assert_eq!(staged.version, version);
                assert_eq!(staged.staging_dir, staging_dir);
                assert_eq!(staged.payload_path, payload_path);
                Ok(())
            },
        );
        assert_eq!(
            status,
            UpdateStatus::Installing {
                version: version.clone()
            }
        );
        assert!(toast.is_none() && quit);
        assert!(pending.is_some());
    }

    #[test]
    fn failed_installation_reports_the_error_and_keeps_windows_open() {
        let mut status = UpdateStatus::Downloading {
            version: "2.0.0".into(),
            progress_pct: Some(98),
        };
        let mut pending = None;
        let mut quit = false;
        let error = "Empreinte SHA-256 incorrecte";
        let toast = apply_update_event(
            UpdateEvent::InstallFailed(error.into()),
            &mut status,
            &mut pending,
            &mut quit,
            |_| unreachable!(),
        );
        assert_eq!(status, UpdateStatus::Error(error.into()));
        assert_eq!(toast.as_deref(), Some(error));
        assert!(pending.is_none() && !quit);
    }

    #[test]
    fn failed_helper_spawn_cleans_staging_and_keeps_windows_open() {
        let staging_dir =
            std::env::temp_dir().join(format!("imagine-apply-test-{}", std::process::id()));
        std::fs::create_dir(&staging_dir).unwrap();
        let staged = StagedUpdate {
            version: "2.0.0".into(),
            payload_path: staging_dir.join("Imagine.dmg"),
            staging_dir: staging_dir.clone(),
        };
        std::fs::write(&staged.payload_path, "payload").unwrap();
        let mut status = UpdateStatus::Downloading {
            version: staged.version.clone(),
            progress_pct: Some(100),
        };
        let mut pending = None;
        let mut quit = false;
        let error = "Démarrage du programme de mise à jour impossible";
        let toast = apply_update_event(
            UpdateEvent::ReadyToApply(staged),
            &mut status,
            &mut pending,
            &mut quit,
            |_| Err(error.into()),
        );
        assert_eq!(status, UpdateStatus::Error(error.into()));
        assert_eq!(toast.as_deref(), Some(error));
        assert!(pending.is_none() && !quit);
        assert!(!staging_dir.exists());
    }

    #[test]
    fn mascot_texture_is_needed_for_onboarding_native_tabs_and_overlays() {
        let mut browser = BrowserState::new_with_defaults(0);
        let new_tab = browser.active_tab.unwrap();
        assert!(mascot_needed(false, false, &browser));

        let web_tab = browser.open_url_in_new_tab("https://example.org/", 1);
        assert!(mascot_needed(false, false, &browser));

        browser.activate_tab(new_tab, 2);
        assert!(mascot_needed(false, false, &browser));
        browser.activate_tab(web_tab, 3);
        assert!(browser.close_tab(new_tab, 4));
        assert!(!mascot_needed(false, false, &browser));
        assert!(mascot_needed(true, false, &browser));
        assert!(mascot_needed(false, true, &browser));
        browser.navigate_active(InternalPage::Settings.url(), 5);
        assert!(mascot_needed(false, false, &browser));
    }

    #[test]
    fn new_profile_reopens_onboarding_after_saving_a_theme_until_completion() {
        let dir =
            std::env::temp_dir().join(format!("imagine-onboarding-test-{}", std::process::id()));
        let args = Args::default();
        let storage = Storage::open_at(&dir).unwrap();
        assert!(!storage.has_saved_settings());
        let (settings, onboarding) = startup_settings(&storage, &args);
        assert!(onboarding);

        let mut browser =
            restore_browser_with_id_base(None, settings, Vec::new(), tab_id_base(1), 0);
        assert!(super::super::change_preferences(
            &mut browser.settings,
            UiAction::SetTheme(ThemeMode::Dark),
        ));
        storage.save_settings(&browser.settings).unwrap();
        drop(storage);

        let storage = Storage::open_at(&dir).unwrap();
        let (settings, onboarding) = startup_settings(&storage, &args);
        assert!(storage.has_saved_settings());
        assert_eq!(settings.theme, ThemeMode::Dark);
        assert!(!settings.onboarding_completed);
        assert!(onboarding);

        save_onboarding_completion(&storage, &settings).unwrap();
        drop(storage);

        let storage = Storage::open_at(&dir).unwrap();
        let (settings, onboarding) = startup_settings(&storage, &args);
        assert!(settings.onboarding_completed);
        assert_eq!(settings.theme, ThemeMode::Dark);
        assert!(!onboarding);
        drop(storage);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn startup_continues_without_onboarding_if_it_cannot_open() {
        assert!(!try_open_startup_onboarding(|| Err(
            "image indisponible".into()
        )));
        assert!(try_open_startup_onboarding(|| Ok(())));
    }

    #[test]
    fn update_relaunch_restores_open_tabs_with_new_tab_startup() {
        let dir = std::env::temp_dir().join(format!("imagine-restore-test-{}", std::process::id()));
        let storage = Storage::open_at(&dir).unwrap();
        let settings = AppSettings {
            startup_behavior: StartupBehavior::NewTab,
            ..AppSettings::default()
        };
        let mut browser = BrowserState::new_with_defaults(0);
        browser.open_url_in_new_tab("https://example.org/", 1);
        let session = persistent_windows([(false, &browser)].into_iter(), &[]);
        storage.save_windows_session(&session).unwrap();

        assert_eq!(startup_session(&storage, &settings, &Args::default()), None);
        let args = crate::parse_args(["--restore-session".to_owned()]);
        let saved = startup_session(&storage, &settings, &args).unwrap();
        let restored = restore_browser_with_id_base(
            saved.windows.into_iter().next(),
            settings,
            Vec::new(),
            tab_id_base(1),
            2,
        );
        assert_eq!(restored.tabs.len(), 2);
        assert_eq!(
            restored.active_tab_meta().unwrap().url,
            "https://example.org/"
        );

        drop(storage);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn sessions_keep_only_public_windows_in_focus_order() {
        let make = |url| {
            let mut browser = BrowserState::new_with_defaults(0);
            browser.navigate_active(url, 0);
            browser
        };
        let public = make("https://example.org/");
        let private = make("https://private.example/");
        let pending = session_from_browser(&make("https://pending.example/"));
        let session = persistent_windows(
            [(false, &public), (true, &private)].into_iter(),
            std::slice::from_ref(&pending),
        );
        assert_eq!(session.windows, [session_from_browser(&public), pending]);
        assert_eq!(session.focused, 0);
        let session = persistent_windows([(true, &private)].into_iter(), &[]);
        assert!(session.windows.is_empty());
        assert_eq!(session.focused, 0);
    }
}
