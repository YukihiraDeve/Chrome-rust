//! Boucle winit, rendu GPU, overlay Omnibox, actions UI et raccourcis.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use imagine_core::{
    apply_divider_drag, classify_input, compute_split_geometry, AppSettings, Bookmark,
    BookmarkFolder, BookmarksBarMode, BrowserState, DetectedBrowser, DownloadItem, DownloadStatus,
    EngineKind, ImportReport, InputIntent, InternalPage, LayoutMode, Lifecycle, PasswordMeta,
    PipDragMode, Shortcut, SplitDividerKind, SplitEdge, SplitLayout, SplitRect, StartupBehavior,
    TabId, UpdateStatus,
};
use imagine_engine::{PipAction, ReaderDocument, Rect};
use imagine_gpu::{FontWeight, GpuContext, GpuSurface, ImageId};
#[cfg(any(target_os = "macos", target_os = "windows"))]
use imagine_platform::FloatingRegion;
use imagine_platform::{
    attach_overlay_window, detach_overlay_window, detect_system_theme, format_bytes, now_ms,
    prefers_reduced_motion, prefers_reduced_transparency, sample_memory,
    set_window_buttons_visible, theme_from_winit, MemorySnapshot,
};
use imagine_search::OmniboxWorker;
use imagine_storage::{HistoryEntry, SavedSession, SavedWindows, Storage};
use imagine_ui::{
    build_frame, counted, handle_context_menu_key, handle_main_menu_key, main_menu_keyboard_active,
    BookmarkDragSurface, ContextMenuState, FrameOutput, MainMenuContext, MainMenuFocus,
    MainMenuScrollPanel, MenuKeyOutcome, MenuNavKey, PlatformChrome, RenderInput,
    SplitDividerDragVisual, UiAction, UiState, SPLIT_PANE_PAD,
};
use winit::dpi::{PhysicalPosition, PhysicalSize, Position};
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{CursorIcon, Window};

use crate::compact::{CompactController, CompactPointerInput, CompactTickOutput};
use crate::ctxmenu;
use crate::extensions::{ExtensionAction, ExtensionRegistry};
use crate::shortcuts::{
    map_edit_event, map_menu_nav_event, map_shortcut_event, map_webview_shortcut, primary_modifier,
    EditCmd, ShortcutCmd,
};
use crate::split_anim::SplitAnimator;
use crate::tabs::{default_zoom, open_tab, TabManager, TabSideEffect};
use crate::updater::{StagedUpdate, UpdateWorker};

#[path = "application.rs"]
mod application;
#[path = "bookmarks.rs"]
mod bookmarks;
#[path = "confirm.rs"]
mod confirm;
#[path = "drag.rs"]
mod drag;
#[path = "onboarding.rs"]
mod onboarding;
#[path = "page_tools.rs"]
mod page_tools;

pub use application::{App, UserEvent};
use drag::{contains, split_partner, DragKind, PointerDrag, ScreenPoint, WindowBounds};

const MEMORY_INTERVAL: Duration = Duration::from_secs(5);
const SESSION_INTERVAL: Duration = Duration::from_secs(30);
const TICK_ACTIVE: Duration = Duration::from_millis(100);
const TICK_LOADING: Duration = Duration::from_millis(33);
const LOAD_TIMEOUT: Duration = Duration::from_secs(20);
const TICK_IDLE: Duration = Duration::from_millis(500);
const TOAST_DURATION: Duration = Duration::from_millis(2400);
const ZOOM_STEP: f64 = 0.10;
const MASCOT_PNG: &[u8] = include_bytes!("../../../assets/mascot-256.png");

#[derive(Clone, Copy)]
struct TitleBarClick {
    time: Instant,
    position: (f32, f32),
}

impl TitleBarClick {
    fn follows(self, previous: Self) -> bool {
        let dx = self.position.0 - previous.position.0;
        let dy = self.position.1 - previous.position.1;
        self.time.duration_since(previous.time) < Duration::from_millis(400) && dx.hypot(dy) < 6.0
    }
}

fn allow_native_shortcut(cmd: &ShortcutCmd, editing: bool, repeat: bool) -> bool {
    match cmd {
        ShortcutCmd::TogglePip | ShortcutCmd::ToggleMenu => !(editing || repeat),
        ShortcutCmd::ToggleSplitPopover => !repeat,
        _ => true,
    }
}

fn frame_interval_from_millihertz(mhz: Option<u32>) -> Duration {
    let Some(rate) = mhz.filter(|&rate| rate >= 30_000).map(u64::from) else {
        return Duration::from_micros(16_667);
    };
    let micros = (1_000_000_000 + rate / 2) / rate;
    Duration::from_micros(micros.clamp(1_000, 33_333))
}

/// Origine (`scheme://hôte[:port]`) d'une URL http(s), sinon chaîne vide.
fn origin_of(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return String::new();
    };
    if scheme != "http" && scheme != "https" {
        return String::new();
    }
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    format!("{scheme}://{host}")
}

fn scroll_delta(delta: MouseScrollDelta, scale: f64) -> f32 {
    match delta {
        MouseScrollDelta::LineDelta(_, y) => y * 48.0,
        MouseScrollDelta::PixelDelta(position) => position.to_logical::<f32>(scale).y,
    }
}

fn pip_cursor_delta(
    start: Option<(f64, f64)>,
    current: Option<(f64, f64)>,
    platform: PlatformChrome,
    scale: f64,
    fallback: (f32, f32),
) -> (f32, f32) {
    let Some((start, current)) = start.zip(current) else {
        return fallback;
    };
    // AppKit fournit déjà des points, alors que GetCursorPos donne des pixels physiques.
    let scale = if platform == PlatformChrome::Windows {
        scale
    } else {
        1.0
    };
    (
        ((current.0 - start.0) / scale) as f32,
        ((current.1 - start.1) / scale) as f32,
    )
}

fn update_hover(
    ui: &mut UiState,
    hover: Option<UiAction>,
    over_parent_folder: bool,
    over_main_menu: bool,
) -> bool {
    let previous = (ui.active_submenu, ui.open_bookmark_subfolder);
    let previous_focus = ui.main_menu_focus;
    let previous_sub_scroll = ui.main_submenu_scroll_y;
    let hover_changed = ui.hovered_action != hover;
    ui.set_hovered_action(hover);
    if !over_main_menu {
        ui.active_submenu = previous.0;
        ui.main_submenu_scroll_y = previous_sub_scroll;
    }
    if over_parent_folder
        && matches!(
            ui.hovered_action,
            Some(
                UiAction::OpenBookmark { .. }
                    | UiAction::DeleteBookmark(_)
                    | UiAction::OpenFolderInTabs(_)
                    | UiAction::OpenFolderInNewWindow(_)
            )
        )
    {
        ui.open_bookmark_subfolder = None;
    }
    hover_changed
        || previous != (ui.active_submenu, ui.open_bookmark_subfolder)
        || previous_focus != ui.main_menu_focus
}

fn apply_main_menu_wheel(
    ui: &mut UiState,
    panels: &[MainMenuScrollPanel],
    point: (f32, f32),
    dy: f32,
) -> Option<bool> {
    if !ui.menu_open {
        return None;
    }
    let panel = panels.iter().rfind(|panel| contains(panel.rect, point))?;
    if panel.submenu.is_none() {
        let next = (ui.main_menu_scroll_y.clamp(0.0, panel.scroll_limit) - dy)
            .clamp(0.0, panel.scroll_limit);
        let changed = next != ui.main_menu_scroll_y;
        if changed {
            ui.main_menu_scroll_y = next;
            ui.active_submenu = None;
            ui.main_submenu_scroll_y = 0.0;
            ui.main_menu_focus = None;
            ui.hovered_action = None;
        }
        Some(changed)
    } else {
        let next = (ui.main_submenu_scroll_y.clamp(0.0, panel.scroll_limit) - dy)
            .clamp(0.0, panel.scroll_limit);
        let changed = next != ui.main_submenu_scroll_y;
        if changed {
            ui.main_submenu_scroll_y = next;
            if matches!(ui.main_menu_focus, Some(MainMenuFocus::Submenu { .. })) {
                ui.main_menu_focus = None;
            }
            ui.hovered_action = None;
        }
        Some(changed)
    }
}

fn update_tab_zoom(browser: &mut BrowserState, action: &UiAction) -> Option<f64> {
    match action {
        UiAction::ZoomIn => browser.adjust_active_zoom(ZOOM_STEP),
        UiAction::ZoomOut => browser.adjust_active_zoom(-ZOOM_STEP),
        UiAction::ResetZoom => browser.set_active_zoom(1.0),
        _ => None,
    }
}

fn toggle_id(ids: &mut Vec<i64>, id: i64) {
    if let Some(index) = ids.iter().position(|&selected| selected == id) {
        ids.remove(index);
    } else {
        ids.push(id);
    }
}

fn change_preferences(settings: &mut AppSettings, action: UiAction) -> bool {
    match action {
        UiAction::SetLayout(layout) => settings.layout = layout,
        UiAction::ToggleCompactTabsPinned => {
            settings.compact_tabs_pinned = !settings.compact_tabs_pinned
        }
        UiAction::ToggleClassicTabsAutohide => {
            settings.classic_tabs_autohide = !settings.classic_tabs_autohide
        }
        UiAction::DismissCompactHint => settings.compact_hint_dismissed = true,
        UiAction::SetTheme(theme) => settings.theme = theme,
        UiAction::SetAccent(accent) => settings.accent = accent,
        UiAction::ToggleHomeButton => settings.show_home_button = !settings.show_home_button,
        UiAction::ToggleDownloadsButton => {
            settings.show_downloads_button = !settings.show_downloads_button
        }
        UiAction::ToggleBookmarksBar | UiAction::SetBookmarksBarMode(_) => {
            use BookmarksBarMode::{Always, Never, NewTabOnly};
            let mode = if let UiAction::SetBookmarksBarMode(mode) = action {
                mode
            } else {
                match settings.bookmarks_bar_mode {
                    NewTabOnly => Always,
                    Always => Never,
                    Never => NewTabOnly,
                }
            };
            settings.bookmarks_bar_mode = mode;
            settings.show_bookmarks_bar = mode != Never;
        }
        UiAction::ToggleChromeTranslucency => {
            settings.chrome_translucent = !settings.chrome_translucent
        }
        UiAction::SetChromeOpacity(value) => {
            settings.chrome_opacity = value.clamp(
                imagine_core::MIN_CHROME_OPACITY,
                imagine_core::MAX_CHROME_OPACITY,
            );
        }
        UiAction::ToggleNewTabShortcuts => {
            settings.show_newtab_shortcuts = !settings.show_newtab_shortcuts
        }
        UiAction::ToggleNewTabTintedBg => settings.newtab_tinted_bg = !settings.newtab_tinted_bg,
        UiAction::ResetAppearanceDefaults => settings.reset_appearance_defaults(),
        UiAction::SetSearchEngine(engine) => {
            settings.search_engine = engine;
            settings.search_engine_name = engine.label().into();
        }
        UiAction::ToggleAutocompleteUrls => {
            settings.autocomplete_urls = !settings.autocomplete_urls
        }
        UiAction::CycleFontSize => settings.font_size = settings.font_size.next(),
        UiAction::CycleDefaultZoom => {
            const ZOOMS: [u16; 9] = [50, 67, 80, 90, 100, 110, 125, 150, 200];
            settings.default_zoom = ZOOMS
                .into_iter()
                .find(|&zoom| zoom > settings.default_zoom)
                .unwrap_or(ZOOMS[0]);
        }
        UiAction::ToggleThirdPartyCookies => {
            settings.block_third_party_cookies = !settings.block_third_party_cookies
        }
        UiAction::CycleSafeBrowsing => settings.safe_browsing = settings.safe_browsing.next(),
        UiAction::ToggleAlwaysHttps => settings.always_https = !settings.always_https,
        UiAction::ToggleDoNotTrack => settings.do_not_track = !settings.do_not_track,
        UiAction::CycleStartupBehavior | UiAction::ToggleRestoreTabs => {
            settings.startup_behavior = match settings.startup_behavior {
                StartupBehavior::NewTab => StartupBehavior::RestoreSession,
                StartupBehavior::RestoreSession => StartupBehavior::NewTab,
            };
        }
        _ => return false,
    }
    true
}

fn pick_import_file(title: &str, extensions: &[&str]) -> std::io::Result<Option<String>> {
    imagine_platform::pick_file_dialog(title, extensions)
        .map(std::fs::read_to_string)
        .transpose()
}

fn clear_imported_cookies(storage: &Storage) -> rusqlite::Result<()> {
    if let Some(dir) = storage.data_dir() {
        let conn = rusqlite::Connection::open_with_flags(
            dir.join("history.sqlite3"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )?;
        conn.execute("DELETE FROM imported_cookies", [])?;
    }
    Ok(())
}

/// Modifie un champ simple. Renvoie `false` si le presse-papiers a refusé la copie.
fn edit_text(field: &mut String, selected: &mut bool, edit: EditCmd) -> bool {
    match edit {
        EditCmd::SelectAll => *selected = true,
        EditCmd::Insert(text) => insert_text(field, selected, &text),
        EditCmd::Paste => {
            if let Some(text) = imagine_platform::read_clipboard_text() {
                insert_text(field, selected, &text);
            }
        }
        EditCmd::Backspace | EditCmd::Delete | EditCmd::DeleteWordBackward
            if std::mem::take(selected) =>
        {
            field.clear()
        }
        EditCmd::Backspace => {
            field.pop();
        }
        EditCmd::Cut => {
            if !imagine_platform::write_clipboard_text(field) {
                return false;
            }
            field.clear();
            *selected = false;
        }
        EditCmd::Copy => return imagine_platform::write_clipboard_text(field),
        EditCmd::DeleteWordBackward => {
            let trimmed = field.trim_end();
            let end = trimmed
                .rsplit_once(char::is_whitespace)
                .map_or(0, |(_, word)| trimmed.len() - word.len());
            field.truncate(end);
        }
        EditCmd::Left | EditCmd::Right | EditCmd::Home | EditCmd::End => *selected = false,
        _ => {}
    }
    true
}

fn insert_text(field: &mut String, selected: &mut bool, text: &str) {
    let mut chars = text.chars().filter(|c| !c.is_control()).peekable();
    if chars.peek().is_some() && std::mem::take(selected) {
        field.clear();
    }
    field.extend(chars);
}

struct OverlayWin {
    // La surface doit être détruite avant la fenêtre.
    surface: GpuSurface,
    window: Arc<Window>,
    pos: PhysicalPosition<i32>,
    scale: f64,
    clip_panels: Vec<(f32, f32, f32, f32, f32)>,
    #[cfg(not(target_os = "windows"))]
    pointer_passthrough: bool,
}

#[cfg(target_os = "macos")]
struct FloatingSurface {
    // IMPORTANT : `surface` doit être droppée AVANT `layer` (ordre des champs Rust).
    surface: GpuSurface,
    layer: imagine_platform::FloatingLayer,
    logical_size: (f32, f32),
    scale: f32,
    visible: bool,
}

#[cfg(target_os = "windows")]
struct FloatingOverlayWin {
    // La surface doit être détruite avant la fenêtre.
    surface: GpuSurface,
    window: Arc<Window>,
    pos: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
    scale: f64,
    regions: Vec<FloatingRegion>,
    visible: bool,
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn to_floating_regions(src: &[(Rect, f32)]) -> Vec<FloatingRegion> {
    src.iter()
        .map(|&(rc, radius)| FloatingRegion {
            x: rc.x,
            y: rc.y,
            width: rc.width,
            height: rc.height,
            radius,
        })
        .collect()
}

/// Ressources et préférences communes à toutes les fenêtres.
struct Shared {
    tabs: TabManager,
    owner: HashMap<TabId, u32>,
    gpu: GpuContext,
    favicon_textures: HashMap<TabId, Arc<[u8]>>,
    storage: Storage,
    settings: AppSettings,
    shortcuts: Vec<Shortcut>,
    preferences_changed: bool,
    bookmarks_changed: bool,
    /// Extensions du profil normal (chargées une fois, publiées après enregistrement).
    extensions: ExtensionRegistry,
    /// La liste des extensions a changé : resynchroniser toutes les fenêtres.
    extensions_changed: bool,
    history_changed: bool,
    bookmarks: Vec<Bookmark>,
    bookmark_folders: Vec<BookmarkFolder>,
    omnibox: OmniboxWorker,
    memory: MemorySnapshot,
    updater: UpdateWorker,
    update_status: UpdateStatus,
    silent_update_check: bool,
    pending_update: Option<StagedUpdate>,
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
    page_tools_tx: crossbeam_channel::Sender<page_tools::PageToolResult>,
    page_tools_rx: crossbeam_channel::Receiver<page_tools::PageToolResult>,
    pointer_drag: Option<PointerDrag>,
    native_url_drag: Option<u32>,
    /// Fenêtre propriétaire et onglet actuellement hébergés par la fenêtre PiP dédiée.
    detached_pip: Option<(u32, TabId)>,
}

impl Shared {
    fn ensure_mascot_texture(&mut self) -> Result<(), String> {
        if !self.gpu.has_image(ImageId::Mascot) {
            self.gpu
                .upload_image_png(ImageId::Mascot, MASCOT_PNG)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn sync_window_favicons(&mut self, browser: &BrowserState) -> bool {
        let mut changed = false;
        for tab in &browser.tabs {
            let image = ImageId::Favicon(tab.id.0);
            changed |= sync_favicon_texture(
                &mut self.favicon_textures,
                tab.id,
                tab.favicon.as_ref(),
                |pixels| match pixels {
                    Some(rgba) => self.gpu.upload_favicon(tab.id.0, rgba),
                    None => {
                        self.gpu.unload_image(image);
                        true
                    }
                },
            );
        }
        changed
    }
}

fn sync_favicon_texture(
    uploaded: &mut HashMap<TabId, Arc<[u8]>>,
    tab: TabId,
    pixels: Option<&Arc<[u8]>>,
    mut write: impl FnMut(Option<&[u8]>) -> bool,
) -> bool {
    if let Some(pixels) = pixels {
        if uploaded
            .get(&tab)
            .is_some_and(|old| Arc::ptr_eq(old, pixels))
        {
            return false;
        }
        if write(Some(pixels)) {
            uploaded.insert(tab, Arc::clone(pixels));
            return true;
        }
    }
    if uploaded.remove(&tab).is_some() {
        write(None);
        return true;
    }
    false
}

fn prune_favicon_textures(
    uploaded: &mut HashMap<TabId, Arc<[u8]>>,
    owners: &HashMap<TabId, u32>,
    mut unload: impl FnMut(TabId),
) {
    // Un transfert conserve son TabId et une fenêtre propriétaire.
    uploaded.retain(|&tab, _| {
        if owners.contains_key(&tab) {
            return true;
        }
        unload(tab);
        false
    });
}

#[derive(Clone, Copy)]
struct PipDragState {
    mode: PipDragMode,
    start_rect: Rect,
    start_cursor: Option<(f64, f64)>,
    base_delta: (f32, f32),
    last_delta: (f32, f32),
}

struct WinState {
    key: u32,
    native_id: usize,
    is_private: bool,
    pending_webextension: Option<imagine_storage::webextensions::PendingWebExtension>,
    overlay: Option<OverlayWin>,
    #[cfg(target_os = "macos")]
    floating: Option<FloatingSurface>,
    #[cfg(target_os = "windows")]
    floating_overlay: Option<FloatingOverlayWin>,
    floating_failed: bool,
    surface: GpuSurface,
    chrome_backdrop_supported: bool,
    window: Arc<Window>,
    browser: BrowserState,
    ui: UiState,
    compact: CompactController,
    pip_drag: Option<PipDragState>,
    dragging_opacity_slider: Option<Rect>,
    split_anim: SplitAnimator,
    split_transition: Option<SplitTransition>,
    dragging_split_divider: Option<usize>,
    last_divider_click: Option<(usize, Instant)>,
    divider_drag_origin: (f32, f32),
    reader_docs: HashMap<TabId, ReaderDocument>,
    reader_scrolls: HashMap<TabId, f32>,
    frame_tab: Option<TabId>,
    tab_drop_content: Rect,
    video_tabs: HashSet<TabId>,
    modifiers: ModifiersState,
    cursor: (f32, f32),
    /// Windows : le curseur est sur le bord haut de redimensionnement, sans `CursorMoved` client.
    resize_edge_hover: bool,
    title_bar_click: Option<TitleBarClick>,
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
    window_fullscreen: bool,
    #[cfg(target_os = "windows")]
    maximize_on_fullscreen_exit: bool,
    // Caches paresseux : remplis uniquement quand la page interne correspondante est ouverte.
    active_bookmarked: bool,
    matching_passwords: Vec<PasswordMeta>,
    history_cache: Vec<HistoryEntry>,
    passwords_cache: Vec<PasswordMeta>,
    detected_browsers: Vec<DetectedBrowser>,
    detected_scanned: bool,
    toast_until: Option<Instant>,
    /// Ouverture de la confirmation d'effacement en attente, pour la garde anti-double-clic.
    confirmation_opened_at: Option<Instant>,
    bookmark_anim_targets: HashMap<i64, (f32, f32)>,
    bookmark_anim_tick: Option<Instant>,
}

struct SplitTransition {
    from: Vec<(TabId, Rect)>,
    spawn: Option<Rect>,
}

struct PaneReaders<'a> {
    docs: Vec<(TabId, &'a ReaderDocument)>,
    scrolls: Vec<(TabId, f32)>,
}

struct ContentFullscreen {
    tab: TabId,
    #[cfg(not(target_os = "macos"))]
    previous: Option<winit::window::Fullscreen>,
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    was_maximized: bool,
}

/// Les actions qui changent la liste des fenêtres sont appliquées par App après le callback.
#[derive(Debug, PartialEq, Eq)]
enum WindowCommand {
    SaveSession,
    Open { urls: Vec<String>, private: bool },
    Close,
    CloseLastTab(TabId),
    Detach(TabId),
    MoveTab { tab: TabId, target: u32 },
    HibernateBackground { notify: bool },
    TogglePipDetach(TabId),
}

struct WindowContext<'a> {
    win: &'a mut WinState,
    shared: &'a mut Shared,
    command: Option<WindowCommand>,
    created_webview: bool,
}

impl<'a> WindowContext<'a> {
    fn new(win: &'a mut WinState, shared: &'a mut Shared) -> Self {
        Self {
            win,
            shared,
            command: None,
            created_webview: false,
        }
    }

    // ---------- Données de pages et toasts ----------

    fn active_page(&self) -> Option<InternalPage> {
        self.win
            .browser
            .active_tab_meta()
            .and_then(|t| InternalPage::from_url(&t.url))
    }

    fn refresh_bookmark_data(&mut self) {
        let ui = &mut self.win.ui;
        let bookmarks = &self.shared.bookmarks;
        let folders = &self.shared.bookmark_folders;
        let has_folder = |id| folders.iter().any(|folder| folder.id == id);
        self.win.active_bookmarked = self
            .win
            .browser
            .active_tab_meta()
            .is_some_and(|tab| bookmarks.iter().any(|bookmark| bookmark.url == tab.url));
        ui.bookmarks_selected_ids
            .retain(|id| bookmarks.iter().any(|b| b.id == *id));
        ui.expanded_sidebar_folders.retain(|id| has_folder(*id));
        if ui.bookmarks_selected_folder > 0 && !has_folder(ui.bookmarks_selected_folder) {
            ui.bookmarks_selected_folder = 0;
            ui.page_scroll_y = 0.0;
        }
        if ui
            .open_bookmark_folder
            .is_some_and(|(id, _)| !has_folder(id))
        {
            ui.close_bookmark_dropdown();
        }
        if ui.open_bookmark_subfolder.is_some_and(|id| !has_folder(id)) {
            ui.open_bookmark_subfolder = None;
            ui.bookmark_subfolder_scroll_y.clear();
        }
        if let Some(popover) = ui.bookmark_popover.as_mut() {
            if !bookmarks
                .iter()
                .any(|bookmark| bookmark.id == popover.bookmark_id)
            {
                ui.bookmark_popover = None;
            } else if !has_folder(popover.folder_id) {
                popover.folder_id = imagine_core::BOOKMARKS_BAR_FOLDER_ID;
            }
        }
    }

    /// Rafraîchit favori/identifiants de l'onglet actif et les listes de la page interne ouverte.
    /// Hors `imagine://passwords`, plus aucun secret n'est conservé en mémoire.
    fn refresh_page_data(&mut self) {
        self.win.dirty = true;
        self.win.sync_video_presence();
        if self.win.ui.onboarding.is_some() {
            return;
        }
        let url = self
            .win
            .browser
            .active_tab_meta()
            .map(|t| t.url.clone())
            .unwrap_or_default();
        let is_web = url.starts_with("http://") || url.starts_with("https://");
        self.refresh_bookmark_data();
        let matching_passwords = if is_web {
            self.shared
                .storage
                .find_passwords_for_origin(&url)
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        if self.win.matching_passwords != matching_passwords {
            self.win.ui.password_picker_open = false;
            self.win.ui.password_picker_scroll_y = 0.0;
        }
        self.win.matching_passwords = matching_passwords;
        let page = self.active_page();
        if page != Some(InternalPage::History) {
            self.win.history_cache = Vec::new();
        }
        if page != Some(InternalPage::Passwords) {
            self.win.passwords_cache = Vec::new();
        }
        if page != Some(InternalPage::Extensions) {
            self.win.pending_webextension = None;
            crate::extensions::leave_page(&mut self.win.ui, &self.shared.extensions);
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
                    self.shared
                        .storage
                        .search_history(&self.win.ui.history_search, 100)
                }
                .unwrap_or_default();
            }
            Some(InternalPage::Bookmarks) => {}
            Some(InternalPage::Passwords) => {
                self.win.passwords_cache = self.shared.storage.list_passwords().unwrap_or_default()
            }
            _ => {
                self.win.ui.clear_sensitive();
                if self.win.ui.add_password_open {
                    self.win.ui.close_add_password();
                }
            }
        }
    }

    fn show_toast(&mut self, msg: impl Into<String>) {
        self.win.ui.toast = Some(msg.into());
        self.win.toast_until = Some(Instant::now() + TOAST_DURATION);
        self.win.dirty = true;
    }

    /// Applique les effets de bord produits par les onglets (identifiants, téléchargements, URL).
    fn handle_effects(&mut self) {
        for fx in std::mem::take(&mut self.shared.tabs.pending_effects) {
            match fx {
                TabSideEffect::PaneActivated(tab) => {
                    if self.win.browser.active_tab != Some(tab)
                        && self
                            .win
                            .browser
                            .active_split_group()
                            .is_some_and(|group| group.panes.contains(&tab))
                        && !self.win.ui.content_fullscreen
                    {
                        self.win.close_popups();
                        self.activate_split_pane(tab, now_ms());
                        self.win.dirty = true;
                    }
                }
                TabSideEffect::ActiveUrlChanged => {
                    self.leave_fullscreen(true);
                    self.win.ui.find_results = None;
                    self.refresh_page_data();
                }
                TabSideEffect::ActiveRouteChanged => self.refresh_page_data(),
                TabSideEffect::TabCreated(tab) => {
                    self.leave_fullscreen(true);
                    self.register_tab(tab);
                    self.reset_active_tab_ui();
                }
                TabSideEffect::FullscreenChanged { tab, active } => {
                    self.fullscreen_changed(tab, active)
                }
                TabSideEffect::Pip { tab, action } => self.pip_action(tab, action),
                TabSideEffect::VideoPresence { tab, present } => {
                    if present {
                        self.win.video_tabs.insert(tab);
                    } else {
                        self.win.video_tabs.remove(&tab);
                    }
                    self.win.sync_video_presence();
                }
                TabSideEffect::TabMediaReset(tab) => {
                    self.clear_tab_media(tab);
                    // Navigation : le scroll et le cycle d'inactivité repartent de zéro.
                    let reading_reset = self.win.compact.reset_tab_reading(tab);
                    if self.win.compact.reset_tab_idle(tab) || reading_reset {
                        self.sync_compact_active_tab();
                    }
                }
                TabSideEffect::ChromeScrollState { tab, reading } => {
                    if self.win.compact.set_tab_reading(tab, reading) {
                        self.sync_compact_active_tab();
                    }
                }
                TabSideEffect::FindResults { current, total } => {
                    if self.win.ui.find_open && !self.win.ui.find_query.is_empty() {
                        self.win.ui.find_results = Some((current, total));
                        self.win.dirty = true;
                    }
                }
                TabSideEffect::Shortcut {
                    key,
                    meta,
                    ctrl,
                    shift,
                    alt,
                } => {
                    if let Some(cmd) = map_webview_shortcut(&key, meta, ctrl, shift, alt) {
                        if matches!(
                            cmd,
                            ShortcutCmd::OpenOmnibox
                                | ShortcutCmd::ToggleMenu
                                | ShortcutCmd::FindInPage
                                | ShortcutCmd::NewTab
                                | ShortcutCmd::OpenHistory
                                | ShortcutCmd::OpenBookmarksManager
                                | ShortcutCmd::ToggleBookmark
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
                TabSideEffect::ContextMenu {
                    tab,
                    x,
                    y,
                    link_url,
                    selection_text,
                    image_url,
                    is_editable,
                    spell_word,
                } => {
                    if self.win.ui.content_fullscreen || self.win.ui.onboarding.is_some() {
                        continue;
                    }
                    if self.win.browser.active_tab != Some(tab) {
                        self.activate_split_pane(tab, now_ms());
                    }
                    let content = self.win.last_frame.as_ref().map(|frame| {
                        frame
                            .pane_webview_rects
                            .iter()
                            .find(|&&(id, _)| id == tab)
                            .map_or(frame.content_rect, |&(_, rect)| rect)
                    });
                    let (cx, cy) = content.map_or((0.0, 0.0), |c| (c.x, c.y));
                    let spelling = spell_word
                        .as_deref()
                        .filter(|_| is_editable)
                        .and_then(|word| imagine_platform::spellcheck_word(word, 5));
                    let items = ctxmenu::web_menu(
                        &self.win.browser,
                        self.win.active_bookmarked,
                        self.win.ui.active_tab_has_video,
                        ctxmenu::WebMenuTarget {
                            link_url: link_url.as_deref(),
                            selection: selection_text.as_deref(),
                            image_url: image_url.as_deref(),
                            editable: is_editable,
                            spelling: spelling.as_deref(),
                        },
                    );
                    imagine_platform::focus_chrome(&self.win.window);
                    self.win.ui.open_context_menu(ContextMenuState {
                        x: cx + x,
                        y: cy + y,
                        items,
                    });
                    self.win.dirty = true;
                }
                TabSideEffect::PageLoadFinished { tab, url } => {
                    if !self.win.is_private {
                        self.inject_imported_cookies(tab, &url);
                    }
                }
                TabSideEffect::CredentialsSubmitted {
                    origin,
                    username,
                    password,
                } => {
                    if self.win.is_private || self.win.ui.onboarding.is_some() {
                        continue;
                    }
                    let known = self
                        .shared
                        .storage
                        .find_passwords_for_origin(&origin)
                        .unwrap_or_default()
                        .iter()
                        .find(|m| m.username == username)
                        .and_then(|m| self.shared.storage.reveal_password(m.id).ok().flatten())
                        .is_some_and(|saved| saved == password);
                    if !known && !origin.is_empty() && !username.is_empty() && !password.is_empty()
                    {
                        self.win.ui.pending_password = Some(imagine_ui::PendingPassword {
                            origin,
                            username,
                            password,
                        });
                        self.win.dirty = true;
                    }
                }
                TabSideEffect::DownloadStarted { url, path, .. } => {
                    let filename = std::path::Path::new(&path)
                        .file_name()
                        .map_or_else(|| path.clone(), |f| f.to_string_lossy().into_owned());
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
                TabSideEffect::DownloadCompleted {
                    url, path, success, ..
                } => {
                    let item = self.shared.downloads.iter_mut().rev().find(|d| {
                        d.status == DownloadStatus::InProgress && d.path == path && d.url == url
                    });
                    let name = item
                        .as_ref()
                        .map(|d| d.filename.clone())
                        .unwrap_or_default();
                    if let Some(d) = item {
                        d.status = if success {
                            DownloadStatus::Completed
                        } else {
                            DownloadStatus::Failed("Échec du téléchargement".into())
                        };
                    }
                    self.show_toast(if success {
                        format!("Téléchargé : {name}")
                    } else {
                        format!("Échec du téléchargement : {name}")
                    });
                }
            }
        }
    }

    // ---------- Smoke test ----------

    fn run_smoke(&mut self, el: &ActiveEventLoop) -> Result<(), String> {
        self.redraw(el)?;
        self.win.ui.open_omnibox("rust ownership");
        self.win.ui.omnibox_suggestions =
            imagine_search::rank_suggestions("rust ownership", &[], &[], &[], 8);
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

    fn publish_settings(&mut self) {
        let settings = self.win.browser.settings.clone();
        self.win.browser.settings.clone_from(&self.shared.settings);
        self.apply_settings(&settings);
        self.shared.settings = settings;
        self.win.apply_chrome_translucency();
        self.shared.preferences_changed = true;
    }

    fn apply_settings(&mut self, settings: &AppSettings) {
        if self.win.browser.settings.adblock_enabled != settings.adblock_enabled {
            self.stop_current_pip();
            self.win.video_tabs.clear();
            self.win.sync_video_presence();
        }
        self.shared
            .tabs
            .apply_settings(&mut self.win.browser, settings);
        self.win.sync_compact_after_layout_change();
    }

    fn save_settings(&mut self) {
        self.publish_settings();
        if !self.shared.smoke {
            if let Err(e) = self.shared.storage.save_settings(&self.shared.settings) {
                tracing::warn!("sauvegarde des réglages : {e}");
            }
        }
    }

    fn save_shortcuts(&mut self) {
        self.shared
            .shortcuts
            .clone_from(&self.win.browser.shortcuts);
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

    fn show_pip_toast(&mut self, message: &'static str) {
        self.show_toast(message);
    }

    fn detached_pip_tab(&self) -> Option<TabId> {
        self.shared
            .detached_pip
            .filter(|&(owner_key, _)| owner_key == self.win.key)
            .map(|(_, tab)| tab)
    }

    fn pip_action(&mut self, tab: TabId, action: PipAction) {
        if let Some(command) = pip_action_command(self.win.ui.pip_tab, tab, action) {
            self.command = Some(command);
            return;
        }
        let detached_pip = self.detached_pip_tab();
        match action {
            PipAction::Enter => {
                if self.win.ui.content_fullscreen || self.win.ui.onboarding.is_some() {
                    self.shared.tabs.exit_pip(tab);
                } else if self
                    .shared
                    .tabs
                    .enter_pip(&mut self.win.browser, &mut self.win.ui, tab)
                {
                    self.win.pip_drag = None;
                    if self.win.browser.active_tab == Some(tab) {
                        self.show_pip_toast(
                            "Incrustation vidéo active — changez d’onglet pour la garder affichée",
                        );
                    }
                }
            }
            PipAction::AspectRatio { width, height } => {
                let content = self.win.last_frame.as_ref().map(|frame| frame.content_rect);
                if update_pip_aspect(&mut self.win.ui, tab, width, height, content) {
                    if let Some((_, rect)) = content.and_then(|content| {
                        pip_target(&self.win.browser, &self.win.ui, content, detached_pip)
                    }) {
                        if let Some(drag) = &mut self.win.pip_drag {
                            // Les deltas reçus restent relatifs au début du geste.
                            drag.start_rect = rect;
                            drag.base_delta = drag.last_delta;
                        }
                        self.shared.tabs.with_tab(tab, |view| view.set_bounds(rect));
                        self.win.bring_floating_to_front();
                    }
                }
            }
            PipAction::Exit => self.stop_pip(tab, false),
            PipAction::Close => self.stop_pip(tab, true),
            PipAction::FocusTab if self.win.ui.pip_tab == Some(tab) => {
                self.dispatch(UiAction::FocusPipTab);
            }
            PipAction::NextCorner
                if self.win.ui.pip_tab == Some(tab) && detached_pip != Some(tab) =>
            {
                self.dispatch(UiAction::CyclePipCorner);
            }
            PipAction::DragStart(mode) if self.win.ui.pip_tab == Some(tab) => {
                self.win.pip_drag = self
                    .win
                    .last_frame
                    .as_ref()
                    .and_then(|frame| {
                        pip_target(
                            &self.win.browser,
                            &self.win.ui,
                            frame.content_rect,
                            detached_pip,
                        )
                    })
                    .map(|(_, start_rect)| PipDragState {
                        mode,
                        start_rect,
                        start_cursor: imagine_platform::global_cursor_position(),
                        base_delta: (0.0, 0.0),
                        last_delta: (0.0, 0.0),
                    });
            }
            PipAction::DragMove { dx, dy } if self.win.ui.pip_tab == Some(tab) => {
                let Some(drag) = &mut self.win.pip_drag else {
                    return;
                };
                let Some(frame) = &self.win.last_frame else {
                    return;
                };
                if self.win.browser.active_tab == Some(tab) || detached_pip == Some(tab) {
                    self.win.pip_drag = None;
                    return;
                }
                let (dx, dy) = pip_cursor_delta(
                    drag.start_cursor,
                    imagine_platform::global_cursor_position(),
                    PlatformChrome::current(),
                    self.win.window.scale_factor(),
                    (dx, dy),
                );
                drag.last_delta = (dx, dy);
                let rect = imagine_ui::apply_pip_drag(
                    drag.start_rect,
                    drag.mode,
                    dx - drag.base_delta.0,
                    dy - drag.base_delta.1,
                    frame.content_rect,
                    self.win.ui.pip_aspect,
                );
                self.win.ui.pip_custom_rect = Some(rect);
                self.shared.tabs.with_tab(tab, |view| view.set_bounds(rect));
                self.win.bring_floating_to_front();
            }
            PipAction::DragEnd if self.win.ui.pip_tab == Some(tab) => self.win.pip_drag = None,
            PipAction::ToggleDetach
            | PipAction::FocusTab
            | PipAction::NextCorner
            | PipAction::DragStart(_)
            | PipAction::DragMove { .. }
            | PipAction::DragEnd => {}
            PipAction::Unavailable => self.show_pip_toast("Aucune vidéo détectée sur cette page"),
        }
    }

    fn toggle_tab_pip(&mut self, tab: TabId) {
        if self.win.ui.pip_tab == Some(tab) {
            self.stop_pip(tab, true);
        } else if !self.win.ui.content_fullscreen && self.win.browser.tab(tab).is_some() {
            if self.shared.tabs.request_pip(tab) {
                self.win.browser.mark_tab_live(tab);
            } else {
                self.show_pip_toast("Aucune vidéo détectée sur cette page");
            }
        }
    }

    fn stop_pip(&mut self, tab: TabId, exit: bool) {
        if self.win.ui.pip_tab == Some(tab) {
            self.win.pip_drag = None;
        }
        self.shared
            .tabs
            .stop_pip(&mut self.win.browser, &mut self.win.ui, tab, exit);
    }

    fn stop_current_pip(&mut self) {
        if let Some(tab) = self.win.ui.pip_tab {
            self.stop_pip(tab, true);
        }
    }

    fn clear_tab_media(&mut self, tab: TabId) {
        self.stop_pip(tab, true);
        self.win.video_tabs.remove(&tab);
        self.win.sync_video_presence();
    }

    fn fullscreen_changed(&mut self, tab: TabId, active: bool) {
        if self.win.ui.onboarding.is_some() {
            return;
        }
        if !active {
            if self
                .win
                .pre_fullscreen
                .as_ref()
                .is_some_and(|fs| fs.tab == tab)
            {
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

        self.stop_current_pip();
        self.win.close_popups();
        self.win.destroy_overlay();
        self.win.hide_floating_layer();
        if self.win.ui.find_open {
            self.win.ui.close_find();
            self.shared.tabs.with_tab(tab, |r| r.clear_find_in_page());
        }
        self.finish_split_divider_drag();
        self.win.split_anim.cancel(&mut self.win.ui);
        self.win.split_transition = None;
        self.win.focus_chrome_pending = false;
        self.win.last_frame = None;
        self.win.window.set_cursor(CursorIcon::Default);
        self.win.pre_fullscreen = Some(ContentFullscreen {
            tab,
            #[cfg(not(target_os = "macos"))]
            previous: self.win.window.fullscreen(),
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            was_maximized: self.win.window.is_maximized(),
        });
        self.win.ui.content_fullscreen = true;
        self.shared.tabs.set_content_fullscreen(tab, true);
        #[cfg(not(target_os = "macos"))]
        self.win.set_window_fullscreen(true);
        self.win.dirty = true;
    }

    fn leave_fullscreen(&mut self, initiated_by_app: bool) {
        let Some(previous) = self.win.pre_fullscreen.take() else {
            return;
        };
        if initiated_by_app {
            self.shared
                .tabs
                .with_tab(previous.tab, |r| r.exit_fullscreen());
        }
        self.win.ui.content_fullscreen = false;
        self.shared.tabs.set_content_fullscreen(previous.tab, false);
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            self.win.window.set_fullscreen(previous.previous);
            self.win.window.set_maximized(previous.was_maximized);
        }
        #[cfg(target_os = "windows")]
        self.win.set_window_fullscreen(previous.previous.is_some());
        self.win.last_frame = None;
        self.win.dirty = true;
    }

    fn reset_active_tab_ui(&mut self) {
        self.win.ui.password_picker_open = false;
        self.win.ui.password_picker_scroll_y = 0.0;
        self.win.ui.page_scroll_y = 0.0;
        self.clear_internal_editors();
        self.win.ui.reader_scroll_y = self
            .win
            .browser
            .active_tab_meta()
            .map_or(0.0, |t| t.scroll_y as f32);
        self.win.ui.find_results = None;
        self.win.ui.load_progress = 0.0;
        self.win.load_started_at = None;
        self.sync_compact_active_tab();
        self.refresh_page_data();
    }

    fn open_url_in_new_tab(&mut self, url: &str, now: u64) {
        if InternalPage::from_url(url) == Some(InternalPage::Welcome) {
            self.dispatch(UiAction::OpenOnboarding);
            return;
        }
        self.leave_fullscreen(true);
        let id = open_tab(&mut self.win.browser, url, now);
        self.register_tab(id);
        if InternalPage::is_catalog_alias(url) && !self.win.is_private {
            self.extension_action(ExtensionAction::SwitchView(
                imagine_ui::ExtensionsView::Catalog,
            ));
        }
    }

    fn close_tab(&mut self, id: TabId, now: u64) {
        if self.win.browser.active_tab == Some(id) {
            self.leave_fullscreen(true);
        }
        let visible_pane = self
            .win
            .browser
            .active_split_group()
            .is_some_and(|group| group.panes.contains(&id));
        let grouped = self.win.browser.split_group_for_tab(id).is_some();
        let transition = visible_pane.then(|| self.win.split_transition(None));
        if !self
            .shared
            .tabs
            .close(&mut self.win.browser, &mut self.win.ui, id, now)
        {
            return;
        }
        self.win.pip_drag = None;
        self.unregister_tab(id);
        // BrowserState crée un nouvel onglet quand le dernier est fermé.
        if let Some(active) = self.win.browser.active_tab {
            self.register_tab(active);
        }
        if grouped {
            self.finish_split_change(transition);
        } else {
            self.win.ui.reader_scroll_y = 0.0;
            self.win.ui.page_scroll_y = 0.0;
            self.sync_compact_active_tab();
        }
        self.win.sync_video_presence();
    }

    fn unregister_tab(&mut self, tab: TabId) {
        self.win.video_tabs.remove(&tab);
        self.win.compact.remove_tab(tab);
        self.win.reader_docs.remove(&tab);
        self.win.reader_scrolls.remove(&tab);
        self.win.ui.split_selected_tabs.retain(|&id| id != tab);
        self.shared.owner.remove(&tab);
    }

    fn finish_split_change(&mut self, transition: Option<SplitTransition>) {
        self.win.split_transition = transition;
        self.win.ui.close_omnibox();
        self.win.ui.close_all_menus();
        self.win.ui.split_selected_tabs.clear();
        self.win.last_divider_click = None;
        self.finish_split_divider_drag();
        self.reset_active_tab_ui();
        self.win.dirty = true;
        self.command = Some(WindowCommand::SaveSession);
    }

    fn set_split_layout(&mut self, layout: SplitLayout, now: u64) {
        let current = self
            .win
            .browser
            .active_split_group()
            .map_or(SplitLayout::Single, |group| group.layout);
        self.win.ui.split_popover_open = false;
        if self.win.browser.active_tab.is_none() || current == layout {
            return;
        }
        self.leave_fullscreen(true);
        let transition = self.win.split_transition(None);
        let before: HashSet<_> = self.win.browser.visible_tabs().into_iter().collect();
        self.win.browser.set_active_split_layout(layout, now);
        for tab in before {
            if self.win.browser.tab(tab).is_none() {
                self.unregister_tab(tab);
            }
        }
        for tab in self.win.browser.visible_tabs() {
            self.register_tab(tab);
        }
        self.finish_split_change(Some(transition));
    }

    fn split_tab_on_edge(
        &mut self,
        tab: TabId,
        partner: TabId,
        edge: SplitEdge,
        from_drop: bool,
        now: u64,
    ) -> bool {
        let frame = self.win.last_frame.as_ref();
        let preview = from_drop.then(|| {
            imagine_ui::layout::split_drop_layout(
                self.win.tab_drop_content,
                edge,
                frame.is_some_and(|frame| frame.compact_active),
            )
        });
        let mut transition = self.win.split_transition(preview.map(|(_, target)| target));
        if let Some((remaining, _)) =
            preview.filter(|_| frame.is_some_and(|frame| !frame.split_active))
        {
            // Au dépôt, seuls les panneaux bougent. Le partenaire part du côté laissé libre
            // et l'onglet glissé part de la cible, même s'il était jusque-là la page active.
            transition.from = vec![(partner, remaining)];
        }
        if self
            .win
            .browser
            .split_tab_with_active(tab, partner, edge, now)
            .is_none()
        {
            return false;
        }
        self.leave_fullscreen(true);
        self.finish_split_change(Some(transition));
        self.win.window.request_redraw();
        true
    }

    fn activate_split_pane(&mut self, tab: TabId, now: u64) -> bool {
        if self.win.browser.active_tab == Some(tab) {
            return self.win.browser.active_split_group().is_some();
        }
        let old_group = self.win.browser.active_split_group().map(|group| group.id);
        if self.win.browser.split_group_for_tab(tab).is_none() {
            return false;
        }
        self.leave_fullscreen(true);
        if self.win.ui.find_open {
            self.dispatch(UiAction::CloseFindInPage);
        }
        if self.win.browser.activate_split_pane(tab, now) {
            if self
                .win
                .browser
                .active_split_group()
                .is_some_and(|group| Some(group.id) != old_group)
            {
                self.win.split_anim.cancel(&mut self.win.ui);
                self.win.split_transition = None;
            }
            self.reset_active_tab_ui();
            true
        } else {
            false
        }
    }

    fn start_split_divider_drag(&mut self, index: usize) {
        let Some((group, content)) = self.win.browser.active_split_group().zip(
            self.win
                .last_frame
                .as_ref()
                .filter(|frame| frame.split_active)
                .map(|frame| frame.content_rect),
        ) else {
            return;
        };
        let geometry = compute_split_geometry(
            split_inner(content),
            group.layout,
            group.primary_ratio,
            group.secondary_ratio,
        );
        let Some(divider) = geometry
            .dividers
            .iter()
            .find(|divider| divider.index == index)
        else {
            return;
        };
        let now = Instant::now();
        if self
            .win
            .last_divider_click
            .take()
            .is_some_and(|(previous, time)| {
                previous == index && now.duration_since(time) < Duration::from_millis(400)
            })
        {
            let transition = self.win.split_transition(None);
            self.win.browser.equalize_split_group(group.id);
            self.finish_split_change(Some(transition));
            return;
        }
        self.win.split_anim.cancel(&mut self.win.ui);
        self.win.split_transition = None;
        self.win.last_divider_click = Some((index, now));
        self.win.dragging_split_divider = Some(index);
        self.win.divider_drag_origin = self.win.cursor;
        self.win.ui.split_dragging_divider = Some(SplitDividerDragVisual {
            divider_index: index,
            kind: divider.kind,
            ratio_pair: divider.ratios,
            snapped: false,
            anchor: self.win.cursor,
        });
    }

    fn update_split_divider_drag(&mut self) -> bool {
        let Some(mut drag) = self.win.ui.split_dragging_divider else {
            return false;
        };
        let Some(index) = self.win.dragging_split_divider else {
            return false;
        };
        let Some((group, content)) = self.win.browser.active_split_group().zip(
            self.win
                .last_frame
                .as_ref()
                .filter(|frame| frame.split_active)
                .map(|frame| frame.content_rect),
        ) else {
            self.finish_split_divider_drag();
            return false;
        };
        let (x, y) = self.win.cursor;
        let (p, s, ratio_pair, snapped) = apply_divider_drag(
            group.layout,
            index,
            split_inner(content),
            x,
            y,
            group.primary_ratio,
            group.secondary_ratio,
        );
        if (x - self.win.divider_drag_origin.0).hypot(y - self.win.divider_drag_origin.1) >= 4.0 {
            self.win.last_divider_click = None;
        }
        self.win.browser.set_split_ratios(group.id, p, s);
        drag.anchor = (x, y);
        drag.ratio_pair = ratio_pair;
        drag.snapped = snapped;
        self.win.ui.split_dragging_divider = Some(drag);
        self.win.dirty = true;
        self.win.window.request_redraw();
        true
    }

    fn finish_split_divider_drag(&mut self) -> bool {
        if self.win.dragging_split_divider.take().is_none() {
            return false;
        }
        self.win.ui.split_dragging_divider = None;
        self.win.dirty = true;
        self.command = Some(WindowCommand::SaveSession);
        true
    }

    fn scroll_split_reader(&mut self, dy: f32) {
        let Some(frame) = &self.win.last_frame else {
            return;
        };
        let Some(tab) = split_reader_at(&self.win.browser, &frame.pane_rects, self.win.cursor)
        else {
            return;
        };
        let Some(meta) = self.win.browser.tab(tab) else {
            return;
        };
        let current = self
            .win
            .reader_scrolls
            .get(&tab)
            .copied()
            .unwrap_or(meta.scroll_y as f32);
        self.apply_reader_scroll(tab, (current - dy).max(0.0));
    }

    /// Molette Reader (vue unique ou panneau Split) : mémorise la position de l'onglet défilé,
    /// met à jour son état « lecture » et signale une activité réelle à l'inactivité de la barre.
    fn apply_reader_scroll(&mut self, tab: TabId, y: f32) {
        if let Some(meta) = self.win.browser.tabs.iter_mut().find(|meta| meta.id == tab) {
            meta.scroll_y = f64::from(y);
        }
        self.win.reader_scrolls.insert(tab, y);
        if self.win.browser.active_tab == Some(tab) {
            // Reste juste à la sortie du Split (vue unique lue depuis `ui.reader_scroll_y`).
            self.win.ui.reader_scroll_y = y;
        }
        let scroll_changed = self.win.compact.update_reader_scroll(tab, y);
        self.win.note_compact_activity(Instant::now());
        if scroll_changed {
            self.sync_compact_active_tab();
        }
        self.win.dirty = true;
    }

    fn sync_compact_active_tab(&mut self) {
        self.win.refresh_compact_idle_inputs();
        let active = self.win.browser.active_tab_meta().map(|t| (t.id, t.engine));
        let compact_active = self.win.is_compact_mode();
        let pinned = self.win.browser.settings.compact_tabs_pinned;
        let overlay_open = self.win.wants_overlay();
        let changed = self.win.compact.sync_active_tab(
            &mut self.win.ui,
            active,
            compact_active,
            pinned,
            overlay_open,
            Instant::now(),
            prefers_reduced_motion(),
        );
        self.win.dirty |= changed;
    }

    /// Position logique réelle du curseur s'il survole encore le bord haut de redimensionnement
    /// Windows en Classique masqué (`CursorLeft` natif sans `CursorMoved`). Sinon `None`.
    fn resize_edge_cursor(&self) -> Option<(f32, f32)> {
        // `is_classic_autohide_mode` exclut déjà Compact ; il précède tout appel système.
        if !self.win.is_classic_autohide_mode() {
            return None;
        }
        let inset = self.win.resize_inset();
        if inset <= 0.0 || !self.win.window.has_focus() || self.shared.pointer_drag.is_some() {
            return None;
        }
        let bounds = WindowBounds::of(&self.win.window)?;
        let screen = ScreenPoint::from_global(imagine_platform::global_cursor_position()?);
        let local = bounds.local(screen);
        (bounds.hit(screen) && on_top_resize_edge(local, inset)).then_some(local)
    }

    /// Fin du suivi dès que le curseur a réellement quitté le bord ; jamais de réarmement.
    fn revalidate_resize_edge(&mut self) {
        if !self.win.resize_edge_hover {
            return;
        }
        // Plus de révélation à suivre (Échap, délai écoulé…) : aucun appel système inutile.
        if !self.win.compact.needs_cursor_tracking(&self.win.ui, false)
            || self.resize_edge_cursor().is_none()
        {
            self.end_resize_edge_hover();
        }
    }

    /// Coupe le suivi du bord et signale une vraie sortie au contrôleur (annule le délai).
    fn end_resize_edge_hover(&mut self) {
        self.win.resize_edge_hover = false;
        self.update_compact_pointer(self.win.cursor.0, self.win.cursor.1, false);
    }

    fn update_compact_pointer(&mut self, x: f32, y: f32, in_bounds: bool) {
        if !self.win.tabs_reveal_mode() {
            return;
        }
        let Some(frame) = self.win.last_frame.as_ref() else {
            return;
        };
        if !(frame.compact_active || frame.classic_tabs_autohide) {
            return;
        }
        let input = CompactPointerInput {
            x,
            y,
            in_bounds: in_bounds
                && !WinState::classic_omnibox_blocks_tab_reveal(
                    &self.win.ui,
                    frame.classic_tabs_autohide,
                ),
            compact_active: true,
            classic_tabs_autohide: frame.classic_tabs_autohide,
            pinned: self.win.tabs_reveal_pinned(),
            overlay_open: self.win.tabs_reveal_overlay_open(),
            hover_keep_rects: &frame.compact_hover_keep_rects,
            pill_rect: frame.compact_pill_rect,
            now: Instant::now(),
            reduce_motion: prefers_reduced_motion(),
        };
        if self.win.compact.on_pointer(&mut self.win.ui, input) {
            self.win.dirty = true;
        }
    }

    pub(super) fn on_global_cursor(&mut self, x: f32, y: f32, in_bounds: bool) {
        if self
            .shared
            .pointer_drag
            .as_ref()
            .is_some_and(|drag| drag.live_detached.is_some())
        {
            return;
        }
        self.update_compact_pointer(x, y, in_bounds);
    }

    // ---------- Boucle ----------

    fn tick(&mut self) -> Duration {
        self.revalidate_resize_edge();
        let now = Instant::now();
        let animating = self.win.tick_bookmark_animation();
        let (split_dirty, split_animating) =
            self.win
                .split_anim
                .step(&mut self.win.ui, now, prefers_reduced_motion());
        self.win.dirty |= split_dirty;
        let compact_tick = self.win.tick_compact(now);
        if self.win.toast_until.is_some_and(|t| now >= t) {
            self.win.toast_until = None;
            self.win.ui.toast = None;
            self.win.dirty = true;
        }

        let loading = self
            .win
            .browser
            .active_tab_meta()
            .is_some_and(|t| t.is_loading);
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
        let busy =
            self.win.ui.omnibox_open || self.win.ui.find_open || self.win.toast_until.is_some();
        let mut delay = if animating
            || split_animating
            || compact_tick.animating
            || self.win.pip_drag.is_some()
        {
            self.win.frame_interval()
        } else if loading {
            TICK_LOADING
        } else if busy {
            TICK_ACTIVE
        } else {
            TICK_IDLE
        };
        if let Some(deadline) = compact_tick.next_deadline {
            delay = delay.min(deadline.saturating_duration_since(now));
        }
        delay
    }

    fn hibernate_background(&mut self) -> usize {
        let visible = self.win.browser.visible_tabs();
        let ids: Vec<_> = self
            .win
            .browser
            .tabs
            .iter()
            .filter(|t| {
                !visible.contains(&t.id)
                    && t.engine == EngineKind::WebView
                    && !t.protection.is_protected()
                    && matches!(t.lifecycle, Lifecycle::Live | Lifecycle::Throttled)
            })
            .map(|t| t.id)
            .collect();
        let count = ids
            .into_iter()
            .filter(|&id| self.shared.tabs.hibernate(&mut self.win.browser, id))
            .count();
        self.trim_gpu();
        self.win.dirty = true;
        count
    }

    fn trim_gpu(&mut self) {
        let mut surfaces = vec![&mut self.win.surface];
        if let Some(o) = self.win.overlay.as_mut() {
            surfaces.push(&mut o.surface);
        }
        #[cfg(target_os = "macos")]
        if let Some(f) = self.win.floating.as_mut() {
            surfaces.push(&mut f.surface);
        }
        #[cfg(target_os = "windows")]
        if let Some(f) = self.win.floating_overlay.as_mut() {
            surfaces.push(&mut f.surface);
        }
        self.shared.gpu.trim_memory(&mut surfaces);
    }

    fn omnibox_refresh(&mut self) {
        let q = self.win.ui.omnibox_input.clone();
        if crate::extensions::keyword_navigation(&self.win.ui, self.win.is_private, None).is_some()
        {
            // Recherche par mot-clé : rien n'est transmis au moteur de suggestions et toute
            // réponse en vol pour une saisie précédente est ignorée.
            self.win.ui.omnibox_suggestions.clear();
            self.win.ui.omnibox_selected = 0;
            self.win.omnibox_request = None;
            return;
        }
        let settings = &self.win.browser.settings;
        let recent = if self.win.is_private {
            Vec::new()
        } else {
            self.shared
                .storage
                .search_recent_queries(&q, 6)
                .unwrap_or_default()
        };
        let hits = if self.win.is_private || !settings.autocomplete_urls {
            Vec::new()
        } else if q.trim().is_empty() {
            self.shared.storage.recent_history(16).unwrap_or_default()
        } else {
            let mut hits = self
                .shared
                .storage
                .search_history(&q, 16)
                .unwrap_or_default();
            for bookmark in self
                .shared
                .storage
                .search_bookmarks(&q, 8)
                .unwrap_or_default()
            {
                if !hits.iter().any(|entry| entry.url == bookmark.url) {
                    hits.push(HistoryEntry {
                        id: bookmark.id,
                        url: bookmark.url,
                        title: bookmark.title,
                        visit_count: 0,
                        last_visited_ms: bookmark.created_at_ms,
                    });
                }
            }
            hits
        };
        let id = self.shared.omnibox.request(
            q,
            hits,
            recent,
            settings.google_suggestions_enabled && !self.win.is_private,
        );
        // Une validation avant la livraison du worker doit utiliser la saisie courante.
        self.win.ui.omnibox_suggestions.clear();
        self.win.ui.omnibox_selected = 0;
        self.win.omnibox_request = Some(id);
    }

    // ---------- Événements fenêtre ----------

    fn logical(&self, p: PhysicalPosition<f64>, win: &Window) -> (f32, f32) {
        let l = p.to_logical::<f64>(win.scale_factor());
        (l.x as f32, l.y as f32)
    }

    fn main_event(
        &mut self,
        el: &ActiveEventLoop,
        event: WindowEvent,
        other_windows: &[(u32, String)],
    ) {
        match event {
            WindowEvent::CloseRequested => self.command = Some(WindowCommand::Close),
            WindowEvent::Resized(size) => {
                self.win.split_anim.cancel(&mut self.win.ui);
                self.shared
                    .gpu
                    .resize_surface(&mut self.win.surface, size.width, size.height);
                let scale = self.win.window.scale_factor();
                self.win.resize_floating(size, scale, &self.shared.gpu);
                if size.width == 0 || size.height == 0 {
                    self.trim_gpu();
                }
                self.win.dirty = true;
            }
            WindowEvent::ThemeChanged(_) => {
                self.win.apply_chrome_translucency();
                self.win.dirty = true;
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.win.split_anim.cancel(&mut self.win.ui);
                let size = self.win.window.inner_size();
                self.win
                    .resize_floating(size, scale_factor, &self.shared.gpu);
                self.win.dirty = true;
            }
            WindowEvent::Moved(_) => {
                self.win.title_bar_click = None;
                self.win.dirty |= self.win.overlay.is_some();
            }
            WindowEvent::Focused(true) => self.win.dirty = true,
            WindowEvent::Focused(false) => {
                if self.win.resize_edge_hover {
                    self.end_resize_edge_hover();
                }
                self.finish_split_divider_drag();
                self.win.last_divider_click = None;
                self.win.title_bar_click = None;
                self.win.pip_drag = None;
                if self.win.dragging_opacity_slider.take().is_some() {
                    self.save_settings();
                }
                if self.win.ui.bookmark_drag.is_some() {
                    self.shared.pointer_drag = None;
                    self.win.cancel_bookmark_drag();
                }
            }
            WindowEvent::ModifiersChanged(m) => self.win.modifiers = m.state(),
            WindowEvent::KeyboardInput { event, .. } => self.on_key(&event),
            WindowEvent::CursorMoved { position, .. } => {
                self.win.cursor = self.logical(position, &self.win.window);
                if self.update_split_divider_drag() {
                    return;
                }
                if let Some(track) = self.win.dragging_opacity_slider {
                    let next = imagine_ui::opacity_from_slider_x(track, self.win.cursor.0);
                    if self.win.browser.settings.chrome_opacity != next {
                        self.win.browser.settings.chrome_opacity = next;
                        self.win.dirty = true;
                    }
                    if self.win.dirty {
                        self.win.window.request_redraw();
                    }
                    return;
                }
                if self
                    .shared
                    .pointer_drag
                    .as_ref()
                    .is_some_and(|drag| drag.live_detached.is_some())
                {
                    return;
                }
                self.win.resize_edge_hover = false;
                self.update_compact_pointer(self.win.cursor.0, self.win.cursor.1, true);
                if self.win.ui.bookmark_drag.is_none() {
                    self.set_hover(self.hit_main(), false);
                }
            }
            WindowEvent::CursorLeft { .. } => {
                // Windows : le bord HTTOP natif émet `CursorLeft` alors que le curseur reste dans la fenêtre.
                if let Some((x, y)) = self.resize_edge_cursor() {
                    self.win.resize_edge_hover = true;
                    self.update_compact_pointer(x, y, true);
                } else {
                    self.win.resize_edge_hover = false;
                    self.update_compact_pointer(self.win.cursor.0, self.win.cursor.1, false);
                }
                self.set_hover(None, false);
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                self.on_left_press();
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => {
                self.finish_split_divider_drag();
                if self.win.dragging_opacity_slider.take().is_some() {
                    self.save_settings();
                    self.win.dirty = true;
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Right,
                ..
            } => {
                self.win.title_bar_click = None;
                self.on_right_click(other_windows);
            }
            WindowEvent::MouseWheel { delta, .. } if self.win.ui.onboarding.is_none() => {
                let dy = scroll_delta(delta, self.win.window.scale_factor());
                // Sur Windows, la molette peut être envoyée à la fenêtre qui conserve le focus.
                let point = self
                    .win
                    .last_overlay_pos
                    .and_then(|_| self.win.last_frame.as_ref()?.overlay_rect)
                    .map_or(self.win.cursor, |r| {
                        (
                            r.x + self.win.overlay_cursor.0,
                            r.y + self.win.overlay_cursor.1,
                        )
                    });
                if self.scroll_password_picker(point, dy)
                    || self.scroll_bookmark_dropdown(point, dy)
                    || self.scroll_main_menu(point, dy)
                {
                    self.win.window.request_redraw();
                    return;
                }
                if let Some(panel) = self
                    .win
                    .last_frame
                    .as_ref()
                    .and_then(|frame| frame.customize_panel_rect)
                    .filter(|panel| self.win.ui.customize_open && contains(*panel, self.win.cursor))
                {
                    let limit = imagine_ui::customize::customize_scroll_limit(panel);
                    self.win.ui.customize_scroll_y =
                        (self.win.ui.customize_scroll_y - dy).clamp(0.0, limit);
                    self.win.dirty = true;
                } else if self
                    .win
                    .last_frame
                    .as_ref()
                    .is_some_and(|frame| frame.split_active)
                {
                    self.scroll_split_reader(dy);
                } else if self
                    .win
                    .browser
                    .active_tab_meta()
                    .is_some_and(|t| t.engine == EngineKind::Reader)
                {
                    let y = (self.win.ui.reader_scroll_y - dy).max(0.0);
                    self.win.ui.reader_scroll_y = y;
                    if let Some(id) = self.win.browser.active_tab {
                        self.apply_reader_scroll(id, y);
                    }
                    self.win.dirty = true;
                } else if self
                    .win
                    .browser
                    .active_tab_meta()
                    .is_some_and(|t| t.engine == EngineKind::Native)
                {
                    let limit = if self.active_page() == Some(InternalPage::Settings) {
                        self.win.last_frame.as_ref().map_or(f32::INFINITY, |f| {
                            imagine_ui::pages::settings_scroll_limit(f.content_rect)
                        })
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
        let frame = self.win.last_frame.as_ref()?;
        let (x, y) = self.win.cursor;
        frame
            .hit_test_floating(x, y)
            .or_else(|| frame.hit_test_main(x, y))
    }

    #[cfg(target_os = "windows")]
    fn floating_overlay_event(&mut self, event: WindowEvent, other_windows: &[(u32, String)]) {
        match event {
            WindowEvent::KeyboardInput { event, .. } => self.on_key(&event),
            WindowEvent::ModifiersChanged(m) => self.win.modifiers = m.state(),
            WindowEvent::CursorMoved { position, .. } => {
                let scale = self
                    .win
                    .floating_overlay
                    .as_ref()
                    .map_or_else(|| self.win.window.scale_factor(), |f| f.scale);
                let l = position.to_logical::<f64>(scale);
                self.win.cursor = (l.x as f32, l.y as f32);
                if self.update_split_divider_drag() {
                    return;
                }
                if let Some(track) = self.win.dragging_opacity_slider {
                    let next = imagine_ui::opacity_from_slider_x(track, self.win.cursor.0);
                    if self.win.browser.settings.chrome_opacity != next {
                        self.win.browser.settings.chrome_opacity = next;
                        self.win.dirty = true;
                    }
                    if self.win.dirty {
                        self.win.window.request_redraw();
                    }
                    return;
                }
                if self
                    .shared
                    .pointer_drag
                    .as_ref()
                    .is_some_and(|drag| drag.live_detached.is_some())
                {
                    return;
                }
                self.update_compact_pointer(self.win.cursor.0, self.win.cursor.1, true);
                let (x, y) = self.win.cursor;
                let hover = self.win.last_frame.as_ref().and_then(|frame| {
                    frame.hit_test_floating(x, y).or_else(|| {
                        // La marge d'ombre Windows peut recouvrir une partie de la gouttière.
                        frame
                            .hit_test_main(x, y)
                            .filter(|action| matches!(action, UiAction::StartSplitDividerDrag(_)))
                    })
                });
                self.set_hover(hover, false);
            }
            WindowEvent::CursorLeft { .. } => {
                self.update_compact_pointer(self.win.cursor.0, self.win.cursor.1, false);
                self.set_hover(None, false);
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                self.on_left_press();
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => {
                self.finish_split_divider_drag();
                if self.win.dragging_opacity_slider.take().is_some() {
                    self.save_settings();
                    self.win.dirty = true;
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Right,
                ..
            } => {
                self.win.title_bar_click = None;
                self.on_right_click(other_windows);
            }
            WindowEvent::RedrawRequested | WindowEvent::Resized(_) => self.win.dirty = true,
            _ => {}
        }
        if self.win.dirty {
            self.win.window.request_redraw();
        }
    }

    fn on_left_press(&mut self) {
        let previous_title_click = self.win.title_bar_click.take();
        if confirm::absorbs_click(
            &self.win.ui,
            self.win.confirmation_opened_at,
            Instant::now(),
        ) {
            return;
        }
        if self.shared.native_url_drag.is_some() {
            return;
        }
        if self.win.overlay.is_some() && self.win.wants_overlay() {
            let hit = self.hit_main();
            let switch_folder = matches!(hit, Some(UiAction::OpenBookmarkBarFolder { folder_id, .. })
                if self.win.ui.open_bookmark_folder.is_some_and(|(open, _)| open != folder_id));
            let switch_to_address =
                self.win.ui.omnibox_from_newtab && hit == Some(UiAction::OpenOmnibox);
            if !switch_folder && !switch_to_address {
                self.dismiss_popups();
                return;
            }
        }
        let action = self.left_press_action();
        let on_tab_bar = self
            .win
            .last_frame
            .as_ref()
            .is_some_and(|frame| contains(frame.tab_bar_rect, self.win.cursor));
        let multiselect = self.win.modifiers == primary_modifier();
        if !multiselect && action != Some(UiAction::ToggleSplitPopover) {
            self.win.dirty |= !self.win.ui.split_selected_tabs.is_empty();
            self.win.ui.split_selected_tabs.clear();
        }
        let mut partner = None;
        let kind = match action {
            Some(UiAction::StartWindowDrag) => {
                let click = TitleBarClick {
                    time: Instant::now(),
                    position: self.win.cursor,
                };
                if previous_title_click.is_some_and(|previous| click.follows(previous)) {
                    self.dispatch(UiAction::WindowMaximize);
                } else {
                    self.win.title_bar_click = Some(click);
                    self.dispatch(UiAction::StartWindowDrag);
                }
                return;
            }
            Some(UiAction::ActivateTab(tab) | UiAction::ActivateSplitPane(tab))
                if on_tab_bar && self.win.browser.tab(tab).is_some() =>
            {
                if multiselect {
                    toggle_split_selection(
                        &mut self.win.ui.split_selected_tabs,
                        self.win.browser.active_tab,
                        tab,
                    );
                    self.win.dirty = true;
                    return;
                }
                partner = split_partner(&self.win.browser, tab);
                DragKind::Tab(tab)
            }
            Some(UiAction::DragCurrentUrl) => {
                let Some(tab) = self.win.browser.active_tab_meta() else {
                    return;
                };
                DragKind::UrlBadge {
                    url: tab.url.clone(),
                    title: tab.title.clone(),
                }
            }
            Some(action @ UiAction::OpenBookmark { id, .. }) => {
                let Some(preview) = self.bookmark_drag_preview(id) else {
                    self.dispatch(action);
                    return;
                };
                self.win.ui.bookmarks_search_focused = false;
                self.win.ui.settings_search_focused = false;
                imagine_platform::focus_chrome(&self.win.window);
                DragKind::Bookmark {
                    preview,
                    tab: self.win.browser.active_tab,
                }
            }
            Some(UiAction::DragChromeOpacitySlider) => {
                if let Some(track) = self.win.last_frame.as_ref().and_then(|f| {
                    find_opacity_slider_track(&f.opacity_slider_rects, self.win.cursor)
                }) {
                    self.win.dragging_opacity_slider = Some(track);
                    let next = imagine_ui::opacity_from_slider_x(track, self.win.cursor.0);
                    if self.win.browser.settings.chrome_opacity != next {
                        self.win.browser.settings.chrome_opacity = next;
                    }
                    self.win.dirty = true;
                }
                return;
            }
            Some(action) => {
                self.dispatch(action);
                return;
            }
            None => {
                self.dismiss_popups();
                self.win.ui.move_bookmarks_menu_open = false;
                self.win.ui.bookmarks_search_focused = false;
                self.win.ui.settings_search_focused = false;
                self.win.ui.history_search_focused = false;
                self.win.dirty = true;
                return;
            }
        };
        let mut drag = PointerDrag::new(self.win.key, self.win.cursor, kind);
        drag.split_partner = partner;
        drag.source_active_tab = self.win.browser.active_tab;
        self.shared.pointer_drag = Some(drag);
    }

    fn bookmark_drag_preview(&self, id: i64) -> Option<imagine_ui::BookmarkDragPreview> {
        let frame = self.win.last_frame.as_ref()?;
        let cursor = self.win.cursor;
        let bookmark = self.shared.bookmarks.iter().find(|b| b.id == id)?;
        let (surface, rect) = [BookmarkDragSurface::Bar, BookmarkDragSurface::Manager]
            .into_iter()
            .find_map(|surface| {
                let area = drag::BookmarkDropArea::new(frame, surface);
                let rest = area.rows.iter().find(|(row_id, _)| *row_id == id)?.1;
                let mut drawn = rest;
                if self.win.ui.bookmark_anim_surface == Some(surface) {
                    if let Some(&(x, y)) = self.win.ui.bookmark_anim_offsets.get(&id) {
                        drawn.x += x;
                        drawn.y += y;
                    }
                }
                contains(drawn, cursor).then_some((surface, drawn))
            })?;
        let width = if surface == BookmarkDragSurface::Manager {
            rect.width.min(320.0)
        } else {
            rect.width
        };
        let grab_x = (cursor.0 - rect.x).min(width - 1.0).max(0.0);
        Some(imagine_ui::BookmarkDragPreview {
            bookmark_id: id,
            label: if bookmark.title.is_empty() {
                bookmark.url.clone()
            } else {
                bookmark.title.clone()
            },
            monogram: imagine_core::extract_monogram(&bookmark.url, &bookmark.title),
            surface,
            cursor,
            grab_offset: (grab_x, cursor.1 - rect.y),
            size: (width, rect.height),
            target_index: None,
            target_folder_drop: None,
        })
    }

    fn left_press_action(&self) -> Option<UiAction> {
        let hit = self.hit_main();
        // Le fond inline reprend l'action du dossier ouvert. La barre reste directement cliquable.
        if self.win.overlay.is_none()
            && self.win.ui.open_bookmark_folder.is_some()
            && matches!(hit, Some(UiAction::OpenBookmarkBarFolder { .. }))
        {
            if let Some(button) = self
                .win
                .last_frame
                .as_ref()?
                .hit_boxes
                .iter()
                .rev()
                .find(|hit| {
                    matches!(hit.action, UiAction::OpenBookmarkBarFolder { .. })
                        && contains(hit.rect, self.win.cursor)
                })
            {
                return Some(button.action.clone());
            }
        }
        hit
    }

    /// Clic droit sur la fenêtre principale : menu contextuel selon la zone survolée.
    fn on_right_click(&mut self, other_windows: &[(u32, String)]) {
        if self.win.ui.content_fullscreen
            || self.win.ui.onboarding.is_some()
            || self.modal_under_cursor()
        {
            return;
        }
        imagine_platform::focus_chrome(&self.win.window);
        let (x, y) = self.win.cursor;
        let hit = self.win.last_frame.as_ref().and_then(|frame| {
            if self.win.ui.open_bookmark_folder.is_some()
                && !frame
                    .bookmark_dropdown_panels
                    .iter()
                    .any(|panel| contains(panel.rect, (x, y)))
            {
                frame
                    .hit_boxes
                    .iter()
                    .rfind(|hit| contains(hit.rect, (x, y)))
                    .map(|hit| hit.action.clone())
            } else {
                frame
                    .hit_test_floating(x, y)
                    .or_else(|| frame.hit_test_main(x, y))
            }
        });
        if hit == Some(UiAction::CloseContextMenu) {
            // Menu déjà ouvert : le fond (mode inline) ne fait que le refermer.
            self.win.ui.close_context_menu();
            self.win.dirty = true;
            return;
        }
        let items = self.context_items(hit, (x, y), other_windows);
        self.open_context_menu((x, y), items);
    }

    fn context_items(
        &self,
        hit: Option<UiAction>,
        point: (f32, f32),
        other_windows: &[(u32, String)],
    ) -> Vec<imagine_ui::ContextMenuItem> {
        let selection = &self.win.ui.bookmarks_selected_ids;
        let manager = self.active_page() == Some(InternalPage::Bookmarks);
        let bookmark_items = |id, url: &str| {
            let manager_row = manager
                && self.win.last_frame.as_ref().is_some_and(|frame| {
                    contains(frame.manager_bookmark_drop_rect, point)
                        && !frame
                            .bookmark_dropdown_panels
                            .iter()
                            .any(|panel| contains(panel.rect, point))
                });
            if manager_row && selection.contains(&id) {
                ctxmenu::bookmarks_selection_menu(selection.len())
            } else {
                ctxmenu::bookmark_item_menu(id, url)
            }
        };
        match hit {
            Some(
                UiAction::OpenBookmarkBarFolder { folder_id, .. }
                | UiAction::SelectBookmarkFolder(folder_id)
                | UiAction::ToggleSidebarFolder(folder_id)
                | UiAction::HoverBookmarkSubfolder(folder_id),
            ) => {
                let can_delete = ![
                    imagine_core::BOOKMARKS_BAR_FOLDER_ID,
                    imagine_core::OTHER_BOOKMARKS_FOLDER_ID,
                ]
                .contains(&folder_id);
                ctxmenu::bookmark_folder_menu(folder_id, can_delete)
            }
            Some(UiAction::OpenBookmark { id, url }) => bookmark_items(id, &url),
            Some(
                UiAction::DeleteBookmark(id)
                | UiAction::ToggleSelectBookmark(id)
                | UiAction::OpenBookmarkRowMenu(id),
            ) => self
                .shared
                .bookmarks
                .iter()
                .find(|b| b.id == id)
                .map_or_else(Vec::new, |b| bookmark_items(id, &b.url)),
            Some(UiAction::ActivateTab(id) | UiAction::CloseTab(id)) => {
                ctxmenu::tab_menu(&self.win.browser, id, other_windows, &self.win.video_tabs)
            }
            Some(UiAction::ActivateSplitPane(id))
                if self
                    .win
                    .last_frame
                    .as_ref()
                    .is_some_and(|frame| contains(frame.tab_bar_rect, point)) =>
            {
                ctxmenu::tab_menu(&self.win.browser, id, other_windows, &self.win.video_tabs)
            }
            Some(
                UiAction::OpenOmnibox
                | UiAction::OpenNewTabSearch
                | UiAction::DragCurrentUrl
                | UiAction::ExpandCompactPill,
            ) => ctxmenu::omnibox_menu(&self.win.browser),
            Some(UiAction::OpenUrl(url)) => ctxmenu::link_menu(&self.win.browser, &url),
            _ if manager && !selection.is_empty() => {
                ctxmenu::bookmarks_selection_menu(selection.len())
            }
            _ => ctxmenu::page_menu(&self.win.browser),
        }
    }

    fn open_context_menu(&mut self, (x, y): (f32, f32), items: Vec<imagine_ui::ContextMenuItem>) {
        if !items.is_empty() && self.save_bookmark_popover() {
            self.win.ui.move_bookmarks_menu_open = false;
            self.win
                .ui
                .open_context_menu(ContextMenuState { x, y, items });
            self.win.ui.hovered_action = None;
            self.win.dirty = true;
        }
    }

    fn scroll_bookmark_dropdown(&mut self, point: (f32, f32), dy: f32) -> bool {
        let Some((root, _)) = self.win.ui.open_bookmark_folder else {
            return false;
        };
        let Some(panel) = self
            .win
            .last_frame
            .as_ref()
            .and_then(|frame| {
                frame
                    .bookmark_dropdown_panels
                    .iter()
                    .rfind(|panel| contains(panel.rect, point))
            })
            .copied()
        else {
            return false;
        };
        let value = if panel.folder_id == root {
            &mut self.win.ui.bookmark_dropdown_scroll_y
        } else {
            self.win
                .ui
                .bookmark_subfolder_scroll_y
                .entry(panel.folder_id)
                .or_default()
        };
        let scroll = (value.clamp(0.0, panel.scroll_limit) - dy).clamp(0.0, panel.scroll_limit);
        if *value != scroll {
            *value = scroll;
            self.win.ui.open_bookmark_subfolder =
                (panel.folder_id != root).then_some(panel.folder_id);
            self.retain_open_subfolder_scroll();
            self.win.ui.hovered_action = None;
            self.win.dirty = true;
        }
        true
    }

    fn retain_open_subfolder_scroll(&mut self) {
        let ui = &mut self.win.ui;
        let mut open = ui.open_bookmark_subfolder;
        let mut path = Vec::new();
        while let Some(id) = open.filter(|id| !path.contains(id)) {
            path.push(id);
            open = self
                .shared
                .bookmark_folders
                .iter()
                .find(|folder| folder.id == id)
                .and_then(|folder| folder.parent_id);
        }
        ui.bookmark_subfolder_scroll_y
            .retain(|id, _| path.contains(id));
    }

    fn overlay_event(&mut self, event: WindowEvent) {
        match event {
            WindowEvent::KeyboardInput { event, .. } => self.on_key(&event),
            WindowEvent::CursorMoved { position, .. } => {
                self.win.last_overlay_pos = Some(position);
                if let Some(o) = &self.win.overlay {
                    self.win.overlay_cursor = position.to_logical::<f32>(o.scale).into();
                }
                if let Some(rect) = self.win.last_frame.as_ref().and_then(|f| f.overlay_rect) {
                    let (x, y) = (
                        rect.x + self.win.overlay_cursor.0,
                        rect.y + self.win.overlay_cursor.1,
                    );
                    self.update_compact_pointer(x, y, true);
                }
                let hover = self.win.last_frame.as_ref().and_then(|f| {
                    f.hit_test_overlay(self.win.overlay_cursor.0, self.win.overlay_cursor.1)
                });
                self.set_hover(hover, true);
            }
            WindowEvent::CursorLeft { .. } => {
                self.win.last_overlay_pos = None;
                self.set_hover(None, true);
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button,
                ..
            } if matches!(button, MouseButton::Left | MouseButton::Right) => {
                self.win.title_bar_click = None;
                if let (Some(o), Some(position)) = (&self.win.overlay, self.win.last_overlay_pos) {
                    self.win.overlay_cursor = position.to_logical::<f32>(o.scale).into();
                }
                let (x, y) = self.win.overlay_cursor;
                let hit = self
                    .win
                    .last_frame
                    .as_ref()
                    .and_then(|f| f.hit_test_overlay(x, y));
                if button == MouseButton::Right {
                    if self.win.ui.pending_confirmation.is_some() {
                        return;
                    }
                    if let Some(rect) = self
                        .win
                        .last_frame
                        .as_ref()
                        .and_then(|frame| frame.overlay_rect)
                    {
                        let point = (rect.x + x, rect.y + y);
                        let items = self.context_items(hit, point, &[]);
                        self.open_context_menu(point, items);
                    }
                } else if confirm::absorbs_click(
                    &self.win.ui,
                    self.win.confirmation_opened_at,
                    Instant::now(),
                ) {
                    // Second clic d'un double-clic : ni « Effacer » ni le voile ne le reçoivent.
                    return;
                } else if let Some(action) = hit {
                    self.dispatch(action);
                } else {
                    // La surface fixe peut recevoir un clic dans sa marge transparente.
                    self.dismiss_popups();
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => {
                self.finish_split_divider_drag();
                if self.win.dragging_opacity_slider.take().is_some() {
                    self.save_settings();
                    self.win.dirty = true;
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if let (Some(o), Some(rect)) = (
                    &self.win.overlay,
                    self.win.last_frame.as_ref().and_then(|f| f.overlay_rect),
                ) {
                    let (x, y) = self.win.overlay_cursor;
                    let point = (rect.x + x, rect.y + y);
                    let dy = scroll_delta(delta, o.scale);
                    if !self.scroll_password_picker(point, dy)
                        && !self.scroll_bookmark_dropdown(point, dy)
                    {
                        self.scroll_main_menu(point, dy);
                    }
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

    fn set_hover(&mut self, hover: Option<UiAction>, overlay: bool) {
        let cursor = match hover {
            Some(UiAction::OpenNewTabSearch) => CursorIcon::Text,
            Some(UiAction::DragChromeOpacitySlider) => CursorIcon::Pointer,
            Some(UiAction::StartSplitDividerDrag(index)) => self
                .win
                .last_frame
                .as_ref()
                .and_then(|frame| {
                    frame
                        .splitter_rects
                        .iter()
                        .find(|&&(i, _, rect)| i == index && contains(rect, self.win.cursor))
                })
                .map_or(CursorIcon::Default, |&(_, kind, _)| {
                    split_divider_cursor(kind)
                }),
            _ => CursorIcon::Default,
        };
        if overlay {
            if let Some(window) = &self.win.overlay {
                window.window.set_cursor(cursor);
            }
        } else {
            self.win.window.set_cursor(cursor);
        }
        let mut point = self.win.cursor;
        let panel_id = self.win.last_frame.as_ref().and_then(|frame| {
            if overlay {
                let rect = frame.overlay_rect?;
                point = (
                    rect.x + self.win.overlay_cursor.0,
                    rect.y + self.win.overlay_cursor.1,
                );
            }
            frame
                .bookmark_dropdown_panels
                .iter()
                .rfind(|panel| contains(panel.rect, point))
                .map(|panel| panel.folder_id)
        });
        let previous = self.win.ui.open_bookmark_subfolder;
        let root = self.win.ui.open_bookmark_folder.map(|(id, _)| id);
        let over_parent_folder = panel_id.is_some() && panel_id == root;
        let over_main_menu = self.win.overlay_opaque
            || (!matches!(hover, Some(UiAction::NoOp | UiAction::ToggleMenu))
                && self.win.last_frame.as_ref().is_some_and(|frame| {
                    (overlay || frame.overlay_rect.is_none())
                        && frame
                            .main_menu_rect
                            .is_some_and(|panel| contains(panel, point))
                }));
        self.win.dirty |= update_hover(&mut self.win.ui, hover, over_parent_folder, over_main_menu);
        if matches!(
            self.win.ui.hovered_action,
            Some(
                UiAction::OpenBookmark { .. }
                    | UiAction::DeleteBookmark(_)
                    | UiAction::OpenFolderInTabs(_)
                    | UiAction::OpenFolderInNewWindow(_)
            )
        ) {
            if let Some(id) = panel_id.filter(|id| Some(*id) != root) {
                self.win.ui.open_bookmark_subfolder = Some(id);
            }
        }
        if previous != self.win.ui.open_bookmark_subfolder {
            self.retain_open_subfolder_scroll();
            self.win.dirty = true;
        }
    }

    fn scroll_password_picker(&mut self, point: (f32, f32), dy: f32) -> bool {
        let Some((panel, limit)) = self
            .win
            .last_frame
            .as_ref()
            .and_then(|frame| frame.password_picker_scroll)
        else {
            return false;
        };
        if !self.win.ui.password_picker_open || !contains(panel, point) {
            return false;
        }
        let scroll = &mut self.win.ui.password_picker_scroll_y;
        let next = (*scroll - dy).clamp(0.0, limit);
        self.win.dirty |= next != *scroll;
        *scroll = next;
        true
    }

    fn scroll_main_menu(&mut self, point: (f32, f32), dy: f32) -> bool {
        let Some(panels) = self
            .win
            .last_frame
            .as_ref()
            .map(|frame| frame.main_menu_panels.as_slice())
        else {
            return false;
        };
        let Some(changed) = apply_main_menu_wheel(&mut self.win.ui, panels, point, dy) else {
            return false;
        };
        self.win.dirty |= changed;
        true
    }

    fn dismiss_popups(&mut self) {
        if self.save_bookmark_popover() {
            self.win.close_popups();
        }
    }

    fn clear_internal_editors(&mut self) {
        let ui = &mut self.win.ui;
        if ui.omnibox_from_newtab {
            ui.close_omnibox();
        }
        ui.history_search_focused = false;
        ui.settings_search_focused = false;
        ui.bookmarks_search_focused = false;
        ui.add_bookmark_modal_open = false;
        ui.new_folder_modal_open = false;
        ui.move_bookmarks_menu_open = false;
        ui.close_add_shortcut();
        ui.close_add_password();
        ui.close_confirmation();
    }

    // ---------- Clavier ----------

    fn on_key(&mut self, event: &KeyEvent) {
        if event.state != ElementState::Pressed {
            return;
        }
        if let Some(state) = &self.win.ui.onboarding {
            if map_shortcut_event(event, self.win.modifiers) == Some(ShortcutCmd::Quit) {
                self.dispatch(UiAction::QuitApp);
            } else if self.win.modifiers.is_empty() && !event.repeat {
                match event.logical_key {
                    Key::Named(NamedKey::Enter) => self.dispatch(state.step.primary_action()),
                    Key::Named(NamedKey::Escape) => self.dispatch(UiAction::OnboardingBack),
                    _ => {}
                }
            }
            return;
        }
        if self.handle_confirmation_key(event) || self.handle_context_menu_nav(event) {
            return;
        }
        let editing = self.win.ui.omnibox_open || self.win.ui.active_text_field().is_some();
        let edit_cmd = map_edit_event(event, self.win.modifiers);
        if editing {
            // Copier / coller / couper / tout sélectionner passent AVANT les raccourcis globaux.
            if let Some(e @ (EditCmd::Copy | EditCmd::Paste | EditCmd::Cut | EditCmd::SelectAll)) =
                edit_cmd.clone()
            {
                self.apply_edit(e);
                return;
            }
        } else if !main_menu_keyboard_active(&self.win.ui)
            && self.active_page() == Some(InternalPage::Bookmarks)
            && !self.win.ui.bookmarks_selected_ids.is_empty()
        {
            match edit_cmd {
                Some(EditCmd::Copy) => {
                    self.dispatch(UiAction::CopySelectedBookmarksUrls);
                    return;
                }
                Some(EditCmd::Delete | EditCmd::Backspace) if self.win.modifiers.is_empty() => {
                    self.dispatch(UiAction::DeleteSelectedBookmarks);
                    return;
                }
                _ => {}
            }
        } else if edit_cmd == Some(EditCmd::Copy) {
            // Hors édition : Cmd/Ctrl+C copie l'URL de l'onglet actif.
            let url = self
                .win
                .browser
                .active_tab_meta()
                .map(|t| t.url.clone())
                .filter(|u| !u.is_empty());
            if let Some(url) = url {
                let ok = imagine_platform::write_clipboard_text(&url);
                self.show_toast(if ok {
                    "Adresse copiée"
                } else {
                    "Copie indisponible"
                });
            }
            return;
        }
        let mut translated = None;
        if let Some(cmd) = map_shortcut_event(event, self.win.modifiers)
            .filter(|cmd| allow_native_shortcut(cmd, editing, event.repeat))
        {
            if editing && matches!(cmd, ShortcutCmd::Back | ShortcutCmd::Forward) {
                // Cmd+←/→ : début / fin de ligne dans l'éditeur (standard macOS).
                if matches!(
                    event.logical_key,
                    Key::Named(NamedKey::ArrowLeft | NamedKey::ArrowRight)
                ) {
                    translated = Some(if cmd == ShortcutCmd::Back {
                        EditCmd::Home
                    } else {
                        EditCmd::End
                    });
                }
            } else {
                self.run_shortcut(cmd);
                return;
            }
        }
        if main_menu_keyboard_active(&self.win.ui) {
            if let Some(nav) = map_menu_nav_event(event, self.win.modifiers) {
                self.handle_menu_nav(nav);
            }
            return;
        }
        let Some(edit) = translated.or(edit_cmd) else {
            return;
        };
        self.apply_edit(edit);
    }

    /// Un menu contextuel ouvert reçoit les flèches, Entrée et Échap avant les champs de saisie.
    fn handle_context_menu_nav(&mut self, event: &KeyEvent) -> bool {
        if self.win.ui.context_menu.is_none() {
            return false;
        }
        let Some(key) = map_menu_nav_event(event, self.win.modifiers) else {
            return false;
        };
        match handle_context_menu_key(&mut self.win.ui, key) {
            MenuKeyOutcome::Ignored => {}
            MenuKeyOutcome::Updated => self.win.dirty = true,
            outcome => {
                // Le surlignage ne doit pas survivre au menu sur un bouton de même action.
                self.win.ui.hovered_action = None;
                self.dispatch(match outcome {
                    MenuKeyOutcome::Trigger(action) => action,
                    _ => UiAction::CloseContextMenu,
                });
            }
        }
        true
    }

    fn handle_menu_nav(&mut self, key: MenuNavKey) {
        let size = self.win.window.inner_size();
        let scale = self.win.window.scale_factor();
        let (width, height) = if size.width > 0 && size.height > 0 {
            (
                (f64::from(size.width) / scale) as f32,
                (f64::from(size.height) / scale) as f32,
            )
        } else {
            (1280.0, 800.0)
        };
        let ctx = MainMenuContext {
            browser: &self.win.browser,
            bookmark_folders: &self.shared.bookmark_folders,
            platform: PlatformChrome::current(),
            width,
            height,
            overlay_opaque: self.win.overlay_opaque,
            main_panel: self.win.last_frame.as_ref().and_then(|f| f.main_menu_rect),
        };
        match handle_main_menu_key(&ctx, &mut self.win.ui, key) {
            MenuKeyOutcome::Ignored => {}
            MenuKeyOutcome::Updated => self.win.dirty = true,
            MenuKeyOutcome::CloseMenu => self.win.close_popups(),
            MenuKeyOutcome::Trigger(action) => self.dispatch(action),
        }
    }

    fn apply_edit(&mut self, edit: EditCmd) {
        if self.win.ui.omnibox_open && !self.win.ui.form_open() {
            self.on_omnibox_edit(edit);
            return;
        }
        match edit {
            EditCmd::Submit | EditCmd::ShiftSubmit => self.submit_field(edit),
            EditCmd::Complete => self.win.ui.move_form_focus(self.win.modifiers.shift_key()),
            edit => self.edit_active_field(edit),
        }
        self.win.dirty = true;
    }

    /// Entrée valide un formulaire ou passe au résultat suivant ; les recherches des pages
    /// filtrent pendant la frappe et n'ont rien à valider.
    fn submit_field(&mut self, edit: EditCmd) {
        let ui = &self.win.ui;
        let action = if ui.bookmark_popover.is_some() {
            UiAction::CloseBookmarkPopover
        } else if ui.add_bookmark_modal_open {
            UiAction::SubmitAddBookmarkModal
        } else if ui.new_folder_modal_open {
            UiAction::SubmitNewFolderModal
        } else if ui.add_password_open {
            UiAction::SubmitAddPassword
        } else if ui.add_shortcut_open {
            UiAction::SubmitAddShortcut
        } else if ui.find_open && edit == EditCmd::ShiftSubmit {
            UiAction::FindPrev
        } else if ui.find_open {
            UiAction::FindNext
        } else {
            return;
        };
        self.dispatch(action);
    }

    /// Même édition pour tous les champs simples : saisie, collage, tout sélectionner, copier
    /// et couper (annoncés), effacement d'un mot.
    fn edit_active_field(&mut self, edit: EditCmd) {
        let copied = match edit {
            EditCmd::Copy => Some("Copié"),
            EditCmd::Cut => Some("Coupé"),
            _ => None,
        };
        let mut selected = self.win.ui.field_all_selected;
        let Some(field) = self.win.ui.active_text_field() else {
            return;
        };
        if copied.is_some() && field.is_empty() {
            return;
        }
        let before = field.clone();
        let ok = edit_text(field, &mut selected, edit);
        let changed = *field != before;
        self.win.ui.field_all_selected = selected;
        if let Some(message) = copied {
            self.show_toast(if ok { message } else { "Copie indisponible" });
        }
        if !changed || self.win.ui.form_open() {
            return;
        }
        if self.win.ui.find_open {
            self.find_query_changed();
        } else {
            self.win.ui.page_scroll_y = 0.0;
            if self.win.ui.history_search_focused {
                self.refresh_page_data();
            }
        }
    }

    fn run_shortcut(&mut self, cmd: ShortcutCmd) {
        if self.win.ui.onboarding.is_some() && cmd != ShortcutCmd::Quit {
            return;
        }
        if self.win.ui.pending_confirmation.is_some() {
            // Une page Web peut encore transmettre ses raccourcis pendant la confirmation.
            match cmd {
                ShortcutCmd::Quit => self.dispatch(UiAction::QuitApp),
                ShortcutCmd::Escape | ShortcutCmd::DismissPopups => {
                    self.dispatch(UiAction::CancelConfirmation)
                }
                _ => {}
            }
            return;
        }
        let action = match cmd {
            ShortcutCmd::OpenOmnibox => UiAction::OpenOmnibox,
            ShortcutCmd::ToggleMenu => {
                let opening = !self.win.ui.menu_open;
                self.dispatch(UiAction::ToggleMenu);
                if opening && main_menu_keyboard_active(&self.win.ui) {
                    self.handle_menu_nav(MenuNavKey::Home);
                }
                return;
            }
            ShortcutCmd::NewTab => UiAction::NewTab,
            ShortcutCmd::NewWindow => UiAction::NewWindow,
            ShortcutCmd::CloseTab => match self.win.browser.active_tab {
                Some(id) if self.win.browser.active_split_group().is_some() => {
                    UiAction::CloseSplitPane(id)
                }
                Some(id) => UiAction::CloseTab(id),
                None => return,
            },
            ShortcutCmd::Reload => UiAction::Reload,
            ShortcutCmd::Back => UiAction::GoBack,
            ShortcutCmd::Forward => UiAction::GoForward,
            ShortcutCmd::ToggleLayout => UiAction::ToggleLayout,
            ShortcutCmd::ToggleSplitPopover => UiAction::ToggleSplitPopover,
            ShortcutCmd::CycleSplitPane(delta) => {
                if self.win.browser.active_split_group().is_some()
                    && !self.win.ui.content_fullscreen
                {
                    let previous = self.win.browser.active_tab;
                    if self.win.ui.find_open {
                        self.dispatch(UiAction::CloseFindInPage);
                    }
                    if self.win.browser.cycle_active_split_pane(delta, now_ms()) != previous {
                        self.win.close_popups();
                        self.reset_active_tab_ui();
                        self.win.dirty = true;
                    }
                } else if cfg!(target_os = "macos") {
                    self.run_shortcut(if delta > 0 {
                        ShortcutCmd::NextTab
                    } else {
                        ShortcutCmd::PrevTab
                    });
                }
                return;
            }
            ShortcutCmd::ToggleCompactTabsPinned => {
                if self.win.is_compact_mode() {
                    UiAction::ToggleCompactTabsPinned
                } else {
                    return;
                }
            }
            ShortcutCmd::ToggleReader => UiAction::ToggleReaderMode,
            ShortcutCmd::TogglePip => UiAction::TogglePip,
            ShortcutCmd::OpenMemory => UiAction::OpenInternalPage(InternalPage::Memory),
            ShortcutCmd::ToggleBookmark => UiAction::OpenBookmarkPopover,
            ShortcutCmd::OpenHistory => UiAction::OpenInternalPage(InternalPage::History),
            ShortcutCmd::OpenBookmarksManager => {
                UiAction::OpenInternalPage(InternalPage::Bookmarks)
            }
            ShortcutCmd::NewPrivateWindow => UiAction::NewPrivateWindow,
            ShortcutCmd::ToggleBookmarksBar => UiAction::ToggleBookmarksBar,
            ShortcutCmd::BookmarkAllTabs => UiAction::BookmarkAllTabs,
            ShortcutCmd::PrintPage => UiAction::PrintPage,
            ShortcutCmd::SavePage => UiAction::SavePage,
            ShortcutCmd::TakeScreenshot => UiAction::TakeScreenshot,
            ShortcutCmd::ToggleDevTools => UiAction::OpenDevTools,
            ShortcutCmd::ViewPageSource => UiAction::ViewPageSource,
            ShortcutCmd::ReportIssue => UiAction::ReportIssue,
            ShortcutCmd::ClearBrowsingData => UiAction::ClearBrowsingData,
            ShortcutCmd::DismissPopups => {
                self.dismiss_popups();
                return;
            }
            ShortcutCmd::OpenDownloads => UiAction::OpenInternalPage(InternalPage::Downloads),
            ShortcutCmd::FindInPage => UiAction::OpenFindInPage,
            ShortcutCmd::ReopenClosedTab => {
                if let Some(id) = self.win.browser.reopen_closed_tab(now_ms()) {
                    self.leave_fullscreen(true);
                    self.win
                        .browser
                        .set_active_zoom(default_zoom(&self.win.browser.settings));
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
            ShortcutCmd::Quit => UiAction::QuitApp,
            ShortcutCmd::ZoomIn => UiAction::ZoomIn,
            ShortcutCmd::ZoomOut => UiAction::ZoomOut,
            ShortcutCmd::ZoomReset => UiAction::ResetZoom,
            ShortcutCmd::ActivateTab(i) => match self.win.browser.tabs.get(i) {
                Some(t) => UiAction::ActivateTab(t.id),
                None => return,
            },
            ShortcutCmd::Escape => {
                if self.win.ui.content_fullscreen {
                    self.leave_fullscreen(true);
                } else if self.finish_split_divider_drag() {
                    self.win.last_divider_click = None;
                } else if let Some(drag) = self
                    .shared
                    .pointer_drag
                    .as_mut()
                    .filter(|drag| drag.window_key == self.win.key)
                {
                    drag.cancelled = true;
                    self.win.clear_split_drop();
                } else if self.win.ui.context_menu.is_some() {
                    self.win.ui.close_context_menu();
                } else if self.win.ui.bookmark_popover.is_some() {
                    self.win.close_popups();
                } else if self.win.ui.add_bookmark_modal_open {
                    self.dispatch(UiAction::CancelAddBookmarkModal);
                } else if self.win.ui.new_folder_modal_open {
                    self.dispatch(UiAction::CancelNewFolderModal);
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
                } else if main_menu_keyboard_active(&self.win.ui) {
                    self.handle_menu_nav(MenuNavKey::Escape);
                } else if self.win.wants_overlay() {
                    self.win.close_popups();
                } else if self.win.ui.move_bookmarks_menu_open {
                    self.win.ui.move_bookmarks_menu_open = false;
                } else if let Some(search) = self.win.ui.active_text_field() {
                    // Il ne reste ici que la recherche d'une page : Échap l'efface et la quitte.
                    search.clear();
                    self.win.ui.settings_search_focused = false;
                    self.win.ui.bookmarks_search_focused = false;
                    self.win.ui.history_search_focused = false;
                    self.win.ui.page_scroll_y = 0.0;
                    self.refresh_page_data();
                } else if self.win.ui.customize_open {
                    self.dispatch(UiAction::CloseCustomize);
                } else if self.win.tabs_reveal_mode()
                    && self.win.ui.compact_tabs_revealed
                    && !self.win.tabs_reveal_pinned()
                {
                    let overlay_open = self.win.tabs_reveal_overlay_open();
                    self.win.compact.hide_tabs_immediately(
                        &mut self.win.ui,
                        overlay_open,
                        Instant::now(),
                        prefers_reduced_motion(),
                    );
                }
                self.win.dirty = true;
                return;
            }
        };
        self.dispatch(action);
    }

    fn update_zoom(&mut self, action: &UiAction) {
        let zoom = update_tab_zoom(&mut self.win.browser, action);
        if let Some(zoom) = zoom {
            if self.shared.tabs.active_is_webview(&self.win.browser) {
                self.shared
                    .tabs
                    .with_active(&self.win.browser, |r| r.set_zoom(zoom));
            }
            if !self.win.ui.menu_open {
                self.show_toast(format!("Zoom {} %", (zoom * 100.0).round()));
            }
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
                    self.win
                        .ui
                        .omnibox_insert_str(&t.replace(['\r', '\n'], " "));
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

    fn find_query_changed(&mut self) {
        self.win.ui.find_results = None;
        if self.win.ui.find_query.is_empty() {
            self.shared
                .tabs
                .with_active(&self.win.browser, |r| r.clear_find_in_page());
        } else {
            let q = self.win.ui.find_query.clone();
            self.shared
                .tabs
                .with_active(&self.win.browser, |r| r.find_in_page(&q, true));
        }
        // `window.find()` peut rendre le focus natif à la WebView.
        imagine_platform::focus_chrome(&self.win.window);
        self.win.focus_chrome_pending = true;
    }

    // ---------- Actions ----------

    fn submit_omnibox(&mut self) {
        // L'index 0 est la sélection par défaut ; une flèche vers une autre suggestion est un choix.
        let index = self.win.ui.omnibox_selected;
        self.navigate_omnibox(index, index > 0);
    }

    fn navigate_omnibox(&mut self, index: usize, explicit: bool) {
        // Mot-clé d'extension (« yt chat noir ») : prioritaire sur la suggestion par défaut,
        // jamais enregistré ni envoyé au moteur de suggestions.
        let keyword = crate::extensions::keyword_navigation(
            &self.win.ui,
            self.win.is_private,
            explicit.then_some(index),
        );
        if let Some(url) = keyword {
            self.win.ui.close_omnibox();
            self.navigate_active(&url);
            return;
        }
        let (raw, search_query) =
            if let Some(suggestion) = self.win.ui.omnibox_suggestions.get(index) {
                (
                    suggestion.target_url.clone(),
                    suggestion.search_query().map(str::to_owned),
                )
            } else {
                let input = self.win.ui.omnibox_input.clone();
                let query = match classify_input(&input) {
                    InputIntent::Search { query, .. } => Some(query),
                    _ => None,
                };
                (input, query)
            };
        self.win.ui.close_omnibox();
        if let Some(query) = search_query {
            self.record_omnibox_search(&query);
        }
        if !raw.trim().is_empty() {
            self.navigate_active(&raw);
        }
    }

    fn record_omnibox_search(&self, query: &str) {
        if !self.win.is_private {
            if let Err(error) = self.shared.storage.record_search_query(query, now_ms()) {
                tracing::warn!("impossible d’enregistrer la recherche Omnibox : {error}");
            }
        }
    }

    fn navigate_active(&mut self, raw: &str) {
        if InternalPage::from_url(raw) == Some(InternalPage::Welcome) {
            self.dispatch(UiAction::OpenOnboarding);
            return;
        }
        self.leave_fullscreen(true);
        if self.win.browser.navigate_active(raw, now_ms()).is_some() {
            if let Some(tab) = self.win.browser.active_tab {
                self.win.reader_docs.remove(&tab);
                self.win.reader_scrolls.remove(&tab);
                if self.win.ui.pip_tab == Some(tab) {
                    self.win.pip_drag = None;
                }
                self.win.video_tabs.remove(&tab);
                self.win.compact.reset_tab_reading(tab);
                self.win.compact.reset_tab_idle(tab);
            }
            self.clear_internal_editors();
            if InternalPage::is_catalog_alias(raw) && !self.win.is_private {
                self.extension_action(ExtensionAction::SwitchView(
                    imagine_ui::ExtensionsView::Catalog,
                ));
            }
            self.win.ui.reader_scroll_y = 0.0;
            self.win.ui.page_scroll_y = 0.0;
            self.win.ui.find_results = None;
            self.shared
                .tabs
                .apply_navigation(&mut self.win.browser, &mut self.win.ui);
            self.sync_compact_active_tab();
            if self
                .win
                .browser
                .active_tab_meta()
                .is_some_and(|t| t.engine != EngineKind::Native)
            {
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
            self.win.split_anim.cancel(&mut self.win.ui);
            self.win.split_transition = None;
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
            self.clear_internal_editors();
            self.win.ui.page_scroll_y = 0.0;
            self.win.ui.reader_scroll_y =
                self.win.browser.tab(id).map_or(0.0, |t| t.scroll_y as f32);
            self.sync_compact_active_tab();
        }
    }

    /// Action d'extension ; une modification enregistrée est publiée aux vues web de toutes
    /// les fenêtres normales, puis à leur interface au prochain `sync_windows`.
    fn extension_action(&mut self, action: ExtensionAction) {
        let changed = crate::extensions::handle(
            &mut self.win.ui,
            self.win.is_private,
            &mut self.shared.extensions,
            &self.shared.storage,
            &mut self.win.pending_webextension,
            || {
                imagine_platform::pick_file_dialog(
                    crate::extensions::PICKER_TITLE,
                    crate::extensions::PICKER_EXTENSIONS,
                )
            },
            action,
        );
        if changed {
            self.shared
                .tabs
                .set_extensions(self.shared.extensions.items());
            if self.shared.extensions.web_changed() {
                self.shared
                    .extensions
                    .publish_web(&self.shared.storage, &mut self.shared.tabs);
                if let Some(error) = self.shared.extensions.web_status() {
                    self.win.ui.extension_status = Some(error);
                }
            }
            self.shared.extensions_changed = true;
            self.win.apply_chrome_translucency();
        }
        self.win.dirty = true;
        self.win.window.request_redraw();
    }

    fn dispatch(&mut self, action: UiAction) {
        if action != UiAction::NoOp {
            self.win.ui.field_all_selected = false;
            self.win.ui.dialog_confirm_focused = false;
        }
        if matches!(
            action,
            UiAction::OpenOmnibox
                | UiAction::OpenNewTabSearch
                | UiAction::PaneOpenOmnibox(_)
                | UiAction::SplitPickerFocusInput(_)
                | UiAction::ExpandCompactPill
                | UiAction::OpenFindInPage
                | UiAction::FindNext
                | UiAction::FindPrev
                | UiAction::NewTab
                | UiAction::FocusSettingsSearch
                | UiAction::FocusBookmarksSearch
                | UiAction::OpenBookmarkPopover
                | UiAction::OpenEditBookmarkPopover(_)
                | UiAction::ToggleBookmark
                | UiAction::OpenAddBookmarkModal
                | UiAction::OpenNewFolderModal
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
        let keep_menu = matches!(
            action,
            UiAction::NoOp
                | UiAction::ToggleMenu
                | UiAction::HoverMainSubmenu(_)
                | UiAction::KeepSubmenuOpen
                | UiAction::ZoomIn
                | UiAction::ZoomOut
                | UiAction::ResetZoom
        );
        let keep_folder = matches!(
            action,
            UiAction::NoOp
                | UiAction::KeepSubmenuOpen
                | UiAction::OpenBookmarkBarFolder { .. }
                | UiAction::HoverBookmarkSubfolder(_)
                | UiAction::DeleteBookmark(_)
        );
        if self.win.ui.bookmark_popover.is_some()
            && !matches!(
                action,
                UiAction::NoOp
                    | UiAction::CloseBookmarkPopover
                    | UiAction::RemovePopoverBookmark
                    | UiAction::TogglePopoverFolderMenu
                    | UiAction::SetPopoverBookmarkFolder(_)
                    | UiAction::OpenBookmarkPopover
            )
        {
            let folder = self.win.ui.bookmark_popover.as_ref().map(|p| p.folder_id);
            if !self.save_bookmark_popover() {
                return;
            }
            if action == UiAction::OpenInternalPage(InternalPage::Bookmarks) {
                self.select_bookmark_folder(folder.unwrap_or_default());
            }
        }
        if self.win.ui.menu_open && !keep_menu {
            self.win.ui.close_main_menu();
            self.win.ui.hovered_action = None;
        }
        if self.win.ui.open_bookmark_folder.is_some() && !keep_folder {
            self.win.ui.close_bookmark_dropdown();
            self.win.ui.hovered_action = None;
        }
        if matches!(
            action,
            UiAction::ToggleSelectBookmark(_)
                | UiAction::ToggleSelectAllBookmarks
                | UiAction::OpenEditBookmarkPopover(_)
                | UiAction::OpenBookmarkRowMenu(_)
                | UiAction::OpenAddBookmarkModal
                | UiAction::OpenNewFolderModal
        ) {
            self.win.ui.bookmarks_search_focused = false;
        }
        if !matches!(action, UiAction::FocusHistorySearch | UiAction::NoOp) {
            self.win.ui.history_search_focused = false;
        }
        if !matches!(action, UiAction::NoOp | UiAction::TogglePasswordPicker) {
            self.win.ui.password_picker_open = false;
        }
        self.dispatch_inner(action);
        self.refresh_page_data();
    }

    fn dispatch_inner(&mut self, action: UiAction) {
        let now = now_ms();
        match action {
            UiAction::AddExtension => self.extension_action(ExtensionAction::Add),
            UiAction::ConfirmExtensionInstall => {
                self.extension_action(ExtensionAction::ConfirmInstall)
            }
            UiAction::CancelExtensionInstall => {
                self.extension_action(ExtensionAction::CancelInstall)
            }
            UiAction::ToggleExtension(id) => self.extension_action(ExtensionAction::Toggle(id)),
            UiAction::RequestRemoveExtension(id) => {
                self.extension_action(ExtensionAction::RequestRemove(id))
            }
            UiAction::ConfirmRemoveExtension => {
                self.extension_action(ExtensionAction::ConfirmRemove)
            }
            UiAction::CancelRemoveExtension => self.extension_action(ExtensionAction::CancelRemove),
            UiAction::ExtensionsPage(page) => self.extension_action(ExtensionAction::Page(page)),
            UiAction::ExtensionConsentPage(page) => {
                self.extension_action(ExtensionAction::ConsentPage(page))
            }
            UiAction::SetExtensionsView(view) => {
                self.extension_action(ExtensionAction::SwitchView(view))
            }
            UiAction::InstallCatalogExtension(id) => {
                self.extension_action(ExtensionAction::SelectCatalogInstall(id))
            }
            UiAction::ActivateTab(id) => self.activate(id),
            UiAction::ActivateSplitPane(id) => {
                self.activate_split_pane(id, now);
            }
            UiAction::ToggleSplitPopover => {
                if !self.win.ui.content_fullscreen {
                    if self.win.ui.split_selected_tabs.len() >= 2 {
                        let transition = self.win.split_transition(None);
                        let selected = std::mem::take(&mut self.win.ui.split_selected_tabs);
                        if self
                            .win
                            .browser
                            .split_tabs_together(&selected, None, now)
                            .is_some()
                        {
                            self.finish_split_change(Some(transition));
                        }
                    } else {
                        let open = !self.win.ui.split_popover_open;
                        self.win.close_popups();
                        self.win.ui.split_popover_open = open;
                    }
                }
            }
            UiAction::SetSplitLayout(layout) => self.set_split_layout(layout, now),
            UiAction::ExitSplitView => self.set_split_layout(SplitLayout::Single, now),
            UiAction::CloseSplitGroup(id) => {
                if let Some(group) = self
                    .win
                    .browser
                    .split_groups
                    .iter()
                    .find(|group| group.id == id)
                {
                    for tab in group.panes.clone() {
                        self.close_tab(tab, now);
                    }
                }
            }
            UiAction::StartSplitDividerDrag(index) => self.start_split_divider_drag(index),
            UiAction::PaneGoBack(tab) => {
                self.shared
                    .tabs
                    .with_tab(tab, |renderer| renderer.go_back());
            }
            UiAction::PaneReload(tab) => {
                if !self.shared.tabs.with_tab(tab, |renderer| renderer.reload()) {
                    self.win.browser.mark_tab_live(tab);
                }
            }
            UiAction::PaneStopLoading(tab) => {
                self.shared.tabs.with_tab(tab, |renderer| renderer.stop());
                if let Some(meta) = self.win.browser.tabs.iter_mut().find(|meta| meta.id == tab) {
                    meta.is_loading = false;
                }
            }
            UiAction::PaneOpenOmnibox(tab) | UiAction::SplitPickerFocusInput(tab) => {
                if self.activate_split_pane(tab, now) {
                    self.dispatch(UiAction::OpenOmnibox);
                    self.win.focus_chrome_pending = true;
                }
            }
            UiAction::TogglePaneMenu(tab) => {
                let was_open = self.win.ui.split_pane_menu.is_some_and(|(id, _)| id == tab);
                self.win.close_popups();
                if !was_open {
                    self.win.ui.split_pane_menu = self.win.last_frame.as_ref().and_then(|frame| {
                        frame
                            .pane_dots_rects
                            .iter()
                            .find(|&&(id, _)| id == tab)
                            .copied()
                    });
                }
            }
            UiAction::OpenSplitPopoverFromPane => {
                self.win.close_popups();
                self.win.ui.split_popover_open = true;
            }
            UiAction::SwapSplitPaneNext(tab) | UiAction::DetachSplitPane(tab) => {
                let transition = self.win.split_transition(None);
                let changed = if matches!(action, UiAction::SwapSplitPaneNext(_)) {
                    self.win.browser.swap_split_pane_next(tab)
                } else {
                    self.win.browser.detach_split_pane(tab, now)
                };
                if changed {
                    self.finish_split_change(Some(transition));
                }
            }
            UiAction::CloseSplitPane(tab) => {
                if self.win.browser.split_group_for_tab(tab).is_some() {
                    self.close_tab(tab, now);
                }
            }
            UiAction::SplitTabWithActive { tab, edge } => {
                if let Some(partner) = split_partner(&self.win.browser, tab) {
                    self.split_tab_on_edge(tab, partner, edge, false, now);
                }
            }
            UiAction::SplitPickerChooseTab { picker, chosen } => {
                let transition = self.win.split_transition(None);
                if self
                    .win
                    .browser
                    .replace_split_pane_with_tab(picker, chosen, now)
                {
                    self.unregister_tab(picker);
                    self.finish_split_change(Some(transition));
                }
            }
            UiAction::CloseTab(id) => {
                if self.win.browser.tabs.len() == 1 && self.win.browser.active_tab == Some(id) {
                    self.command = Some(WindowCommand::CloseLastTab(id));
                } else {
                    self.close_tab(id, now);
                }
            }
            UiAction::NewTab => {
                self.leave_fullscreen(true);
                self.clear_internal_editors();
                let id = open_tab(&mut self.win.browser, InternalPage::NewTab.url(), now);
                self.register_tab(id);
                self.win.ui.reader_scroll_y = 0.0;
                self.win.ui.page_scroll_y = 0.0;
                self.win.ui.open_omnibox("");
                self.omnibox_refresh();
            }
            UiAction::NewWindow | UiAction::NewPrivateWindow => {
                self.win.close_popups();
                self.command = Some(WindowCommand::Open {
                    urls: Vec::new(),
                    private: action == UiAction::NewPrivateWindow,
                });
            }
            UiAction::CheckForUpdates => {
                self.win.close_popups();
                if !self.shared.update_status.has_actionable_update()
                    && self.shared.update_status != UpdateStatus::Checking
                {
                    self.shared.update_status = UpdateStatus::Checking;
                    self.win.sync_update_status(&self.shared.update_status);
                    if !self.shared.silent_update_check {
                        self.shared.updater.check_async(true);
                    }
                }
            }
            UiAction::InstallUpdate => {
                self.win.close_popups();
                if let UpdateStatus::Available(update) = self.shared.update_status.clone() {
                    self.shared.update_status = UpdateStatus::Downloading {
                        version: update.version.clone(),
                        progress_pct: Some(0),
                    };
                    self.win.sync_update_status(&self.shared.update_status);
                    self.shared.updater.download_and_stage_async(update);
                }
            }
            UiAction::OpenUrlInNewWindow(url) => {
                self.command = Some(WindowCommand::Open {
                    urls: vec![url],
                    private: self.win.is_private,
                });
            }
            UiAction::DetachTabToNewWindow(tab) => self.command = Some(WindowCommand::Detach(tab)),
            UiAction::MoveTabToWindow { tab, window_key } => {
                self.command = Some(WindowCommand::MoveTab {
                    tab,
                    target: window_key,
                });
            }
            UiAction::GoBack => {
                self.leave_fullscreen(true);
                self.shared
                    .tabs
                    .with_active(&self.win.browser, |r| r.go_back());
            }
            UiAction::GoForward => {
                self.leave_fullscreen(true);
                self.shared
                    .tabs
                    .with_active(&self.win.browser, |r| r.go_forward());
            }
            UiAction::Reload => {
                self.leave_fullscreen(true);
                if !self
                    .shared
                    .tabs
                    .with_active(&self.win.browser, |r| r.reload())
                {
                    if let Some(id) = self.win.browser.active_tab {
                        self.win.browser.mark_tab_live(id);
                    }
                }
            }
            UiAction::OpenOmnibox | UiAction::DragCurrentUrl => {
                self.leave_fullscreen(true);
                let initial = match self.win.browser.active_tab_meta() {
                    Some(t)
                        if !matches!(
                            InternalPage::from_url(&t.url),
                            Some(InternalPage::NewTab | InternalPage::SplitPicker)
                        ) =>
                    {
                        t.url.clone()
                    }
                    _ => String::new(),
                };
                self.win.ui.open_omnibox(&initial);
                self.omnibox_refresh();
            }
            UiAction::OpenNewTabSearch => {
                if !(self.win.ui.omnibox_open && self.win.ui.omnibox_from_newtab) {
                    self.leave_fullscreen(true);
                    self.win.ui.open_newtab_search();
                    self.omnibox_refresh();
                }
            }
            UiAction::CloseOmnibox => self.win.ui.close_omnibox(),
            UiAction::SelectSuggestion(i) => {
                if i < self.win.ui.omnibox_suggestions.len() {
                    self.navigate_omnibox(i, true);
                }
                self.destroy_overlay();
                self.win.dirty = true;
                self.win.window.request_redraw();
            }
            UiAction::OpenUrl(url) | UiAction::OpenBookmark { url, .. } => {
                self.navigate_active(&url)
            }
            UiAction::OpenAddShortcut => self.win.ui.open_add_shortcut(),
            UiAction::SubmitAddShortcut => {
                let (t, u) = (
                    self.win.ui.add_shortcut_title.clone(),
                    self.win.ui.add_shortcut_url.clone(),
                );
                if self.win.browser.add_shortcut(&t, &u).is_some() {
                    self.save_shortcuts();
                    self.win.ui.close_add_shortcut();
                    self.show_toast("Raccourci ajouté");
                } else {
                    let valid = matches!(classify_input(&u), InputIntent::DirectUrl(_));
                    self.show_toast(if valid {
                        "Ce raccourci existe déjà"
                    } else {
                        "Saisissez une adresse Web valide"
                    });
                }
            }
            UiAction::CancelAddShortcut => self.win.ui.close_add_shortcut(),
            UiAction::FocusAddShortcutTitle => self.win.ui.add_shortcut_focus_url = false,
            UiAction::FocusAddShortcutUrl => self.win.ui.add_shortcut_focus_url = true,
            UiAction::RemoveShortcut(id) => {
                if self.win.browser.remove_shortcut(&id) {
                    self.save_shortcuts();
                    self.show_toast("Raccourci supprimé");
                }
            }
            UiAction::ToggleLayout => {
                self.win.browser.toggle_layout();
                self.save_settings();
            }
            UiAction::ToggleMenu => {
                let open = !self.win.ui.menu_open;
                self.win.close_popups();
                self.win.ui.menu_open = open;
                if open {
                    imagine_platform::focus_chrome(&self.win.window);
                    self.win.focus_chrome_pending = true;
                }
            }
            UiAction::CycleTheme => {
                self.win.browser.cycle_theme();
                self.save_settings();
            }
            UiAction::OpenInternalPage(p) => {
                self.win.close_popups();
                self.clear_internal_editors();
                let on_native = self
                    .win
                    .browser
                    .active_tab_meta()
                    .is_some_and(|t| t.engine == EngineKind::Native);
                if on_native {
                    self.navigate_active(p.url());
                } else {
                    self.open_url_in_new_tab(p.url(), now);
                }
            }
            UiAction::ToggleReaderMode => {
                self.win.ui.close_main_menu();
                let Some(meta) = self.win.browser.active_tab_meta() else {
                    return;
                };
                let target = match meta.engine {
                    EngineKind::WebView => EngineKind::Reader,
                    EngineKind::Reader => EngineKind::WebView,
                    EngineKind::Native => return,
                };
                let id = meta.id;
                self.leave_fullscreen(true);
                if self.win.browser.switch_active_engine(target) {
                    self.clear_tab_media(id);
                    self.shared.tabs.drop_tab(id);
                    self.win.reader_docs.remove(&id);
                    self.win.reader_scrolls.remove(&id);
                    self.win.ui.reader_scroll_y = 0.0;
                    self.win.compact.reset_tab_reading(id);
                    self.win.compact.reset_tab_idle(id);
                    self.sync_compact_active_tab();
                }
            }
            UiAction::TogglePip => {
                if let Some(tab) = self.win.browser.active_tab {
                    self.toggle_tab_pip(tab);
                }
            }
            UiAction::ToggleTabPip(tab) => self.toggle_tab_pip(tab),
            UiAction::ClosePip => self.stop_current_pip(),
            UiAction::FocusPipTab => {
                if let Some(tab) = self.win.ui.pip_tab {
                    self.activate(tab);
                }
            }
            UiAction::CyclePipCorner => {
                self.win.pip_drag = None;
                self.win.ui.pip_custom_rect = None;
                self.win.ui.pip_corner = self.win.ui.pip_corner.next();
            }
            UiAction::HibernateTab(id) => {
                self.shared.tabs.hibernate(&mut self.win.browser, id);
            }
            UiAction::HibernateAllBackground => {
                self.command = Some(WindowCommand::HibernateBackground { notify: true });
            }
            UiAction::ToggleEcoMode => {
                let enable = toggle_eco_policy(&mut self.win.browser.settings.memory_policy);
                let toast = if enable {
                    "Mode Éco activé (1 WebView max)"
                } else {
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
                if self.win.ui.onboarding.is_some() {
                    s.block_third_party_cookies = s.adblock_enabled;
                }
                self.save_settings();
            }
            UiAction::ToggleGoogleSuggestions => {
                let s = &mut self.win.browser.settings;
                s.google_suggestions_enabled = !s.google_suggestions_enabled;
                self.save_settings();
            }
            UiAction::AdjustMaxLiveWebviews(d) => {
                let p = &mut self.win.browser.settings.memory_policy;
                p.max_live_webviews =
                    (p.max_live_webviews as i64 + i64::from(d)).clamp(1, 16) as usize;
                self.save_settings();
            }
            UiAction::WindowMinimize => self.win.window.set_minimized(true),
            UiAction::WindowMaximize => self
                .win
                .window
                .set_maximized(!self.win.window.is_maximized()),
            UiAction::WindowClose => self.command = Some(WindowCommand::Close),
            UiAction::NoOp => {}
            UiAction::StopLoading => {
                self.shared
                    .tabs
                    .with_active(&self.win.browser, |r| r.stop());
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
            UiAction::OpenBookmarkPopover => {
                if self.win.ui.bookmark_popover.is_some() {
                    self.save_bookmark_popover();
                } else {
                    self.open_bookmark_popover(now);
                }
            }
            UiAction::ToggleBookmark => {
                if self.win.active_bookmarked {
                    if let Some(tab) = self.win.browser.active_tab_meta() {
                        let result = self.shared.storage.remove_bookmark_by_url(&tab.url);
                        if self.bookmark_result(result) {
                            self.show_toast("Favori supprimé");
                        }
                    }
                } else {
                    self.open_bookmark_popover(now);
                }
            }
            UiAction::OpenEditBookmarkPopover(id) => self.open_edit_bookmark_popover(id),
            UiAction::OpenBookmarkRowMenu(id) => {
                if let Some(bookmark) = self.shared.bookmarks.iter().find(|b| b.id == id) {
                    self.open_context_menu(
                        self.win.cursor,
                        ctxmenu::bookmark_item_menu(id, &bookmark.url),
                    );
                }
            }
            UiAction::DeleteBookmark(id) => {
                self.win.ui.hovered_action = None;
                let result = self.shared.storage.remove_bookmark(id);
                if self.bookmark_result(result) {
                    self.show_toast("Favori supprimé");
                }
            }
            UiAction::DeleteHistoryEntry(id) => {
                match self.shared.storage.delete_history_entry(id) {
                    Ok(deleted) => self.shared.history_changed |= deleted,
                    Err(e) => {
                        tracing::warn!("suppression d’une entrée d’historique : {e}");
                        self.show_toast("Impossible de modifier l’historique");
                    }
                }
            }
            UiAction::ClearHistory
            | UiAction::ClearBrowsingData
            | UiAction::DeletePassword(_)
            | UiAction::DeleteSelectedBookmarks
            | UiAction::DeleteBookmarkFolder(_) => self.request_deletion(&action),
            UiAction::ConfirmPendingAction => self.run_confirmed_deletion(),
            UiAction::CancelConfirmation => {
                self.win.confirmation_opened_at = None;
                self.win.ui.close_confirmation();
            }
            UiAction::FocusHistorySearch => self.win.ui.history_search_focused = true,
            UiAction::SavePendingPassword => {
                if let Some(p) = self.win.ui.pending_password.take() {
                    match self.shared.storage.save_password(
                        &p.origin,
                        &p.username,
                        &p.password,
                        now,
                    ) {
                        Ok(_) => {
                            if self.win.browser.settings.sync_os_keychain {
                                let _ = imagine_platform::os_vault_save(
                                    &p.origin,
                                    &p.username,
                                    &p.password,
                                );
                            }
                            self.show_toast("Mot de passe enregistré");
                        }
                        Err(e) => {
                            tracing::warn!("enregistrement du mot de passe : {e}");
                            self.show_toast("Impossible d’enregistrer le mot de passe");
                        }
                    }
                }
            }
            UiAction::DismissPendingPassword => self.win.ui.pending_password = None,
            UiAction::AutofillPassword(id) => self.autofill(id),
            UiAction::TogglePasswordPicker => {
                let open =
                    !self.win.ui.password_picker_open && !self.win.matching_passwords.is_empty();
                self.win.close_popups();
                self.win.ui.password_picker_open = open;
            }
            UiAction::ToggleRevealPassword(id) => {
                if self
                    .win
                    .ui
                    .revealed_password
                    .as_ref()
                    .is_some_and(|(rid, _)| *rid == id)
                {
                    self.win.ui.revealed_password = None;
                } else {
                    self.win.ui.revealed_password = self
                        .shared
                        .storage
                        .reveal_password(id)
                        .ok()
                        .flatten()
                        .map(|s| (id, s));
                }
            }
            UiAction::CopyPassword(id) => {
                let ok = self
                    .shared
                    .storage
                    .reveal_password(id)
                    .ok()
                    .flatten()
                    .is_some_and(|s| imagine_platform::write_clipboard_text(&s));
                self.show_toast(if ok {
                    "Mot de passe copié"
                } else {
                    "Copie indisponible"
                });
            }
            UiAction::OpenAddPassword => {
                let origin = self
                    .win
                    .browser
                    .active_tab_meta()
                    .map(|t| origin_of(&t.url))
                    .unwrap_or_default();
                self.win.ui.open_add_password(&origin);
            }
            UiAction::CancelAddPassword => self.win.ui.close_add_password(),
            UiAction::FocusAddPasswordField(f) => self.win.ui.add_password_field = f.min(2),
            UiAction::SubmitAddPassword => {
                let origin = self.win.ui.add_password_origin.clone();
                let user = self.win.ui.add_password_user.clone();
                let secret = std::mem::take(&mut self.win.ui.add_password_secret);
                match self
                    .shared
                    .storage
                    .save_password(&origin, &user, &secret, now)
                {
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
            UiAction::OpenFindInPage => match self.active_page() {
                Some(InternalPage::Bookmarks) => self.win.ui.bookmarks_search_focused = true,
                Some(InternalPage::Settings) => self.win.ui.settings_search_focused = true,
                Some(InternalPage::History) => self.win.ui.history_search_focused = true,
                _ if self.shared.tabs.active_is_webview(&self.win.browser) => {
                    self.leave_fullscreen(true);
                    self.win.ui.open_find();
                    self.win.focus_chrome_pending = true;
                }
                _ => {}
            },
            UiAction::CloseFindInPage => {
                self.win.ui.close_find();
                self.shared
                    .tabs
                    .with_active(&self.win.browser, |r| r.clear_find_in_page());
            }
            UiAction::FindNext | UiAction::FindPrev => {
                let forward = action == UiAction::FindNext;
                let q = self.win.ui.find_query.clone();
                if !q.is_empty() {
                    self.shared
                        .tabs
                        .with_active(&self.win.browser, |r| r.find_in_page(&q, forward));
                    imagine_platform::focus_chrome(&self.win.window);
                }
                self.win.focus_chrome_pending = true;
            }
            UiAction::ResetZoom | UiAction::ZoomIn | UiAction::ZoomOut => self.update_zoom(&action),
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
                if let Some(tab) = self.win.ui.pip_tab {
                    if tab != id
                        && self.win.browser.tab(id).is_some()
                        && self
                            .win
                            .browser
                            .tab(tab)
                            .is_some_and(|t| !t.protection.pinned)
                    {
                        self.stop_pip(tab, true);
                    }
                }
                let closed = self.win.browser.close_other_tabs(id, now);
                for c in closed {
                    self.shared.tabs.drop_tab(c);
                    self.unregister_tab(c);
                }
                self.win.ui.reader_scroll_y = 0.0;
                self.win.ui.page_scroll_y = 0.0;
                self.sync_compact_active_tab();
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
                let text = imagine_platform::read_clipboard_text()
                    .unwrap_or_default()
                    .replace(['\r', '\n'], " ");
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
                    if let InputIntent::Search { query, .. } = classify_input(&text) {
                        self.record_omnibox_search(&query);
                    }
                    self.navigate_active(&text);
                }
            }
            UiAction::PasteIntoPage => {
                match imagine_platform::read_clipboard_text().filter(|t| !t.is_empty()) {
                    Some(text) => {
                        self.shared
                            .tabs
                            .with_active(&self.win.browser, |r| r.paste_text(&text));
                    }
                    None => self.show_toast("Presse-papiers vide"),
                }
            }
            UiAction::ReplaceMisspelledWord(replacement) => {
                if let Some(tab) = self.win.browser.active_tab {
                    self.shared.tabs.replace_spell_word(tab, &replacement);
                }
            }
            UiAction::CloseContextMenu => self.win.ui.close_context_menu(),
            UiAction::ImportBrowserProfile(idx) => {
                match self.win.detected_browsers.get(idx).cloned() {
                    Some(b) => {
                        let rep =
                            imagine_storage::import_browser_profile(&self.shared.storage, &b, now);
                        // L'import peut avoir écrit des favoris avant de produire un avertissement.
                        self.shared.reload_bookmarks();
                        self.finish_import(rep);
                    }
                    None => self.show_toast("Navigateur introuvable"),
                }
            }
            UiAction::OpenGooglePasswordManager => {
                self.open_url_in_new_tab("https://passwords.google.com/options", now);
                self.win.ui.page_scroll_y = 0.0;
                self.show_toast("Exportez en CSV sur Google, puis cliquez sur Importer CSV");
            }
            UiAction::ImportPasswordsCsv => self.import_passwords_csv(now),
            UiAction::ImportCookiesFile => self.import_cookies_file(),
            UiAction::ImportBookmarksHtml => self.import_bookmarks_html(),
            UiAction::OpenOnboarding => {
                if let Err(e) = self.open_onboarding() {
                    tracing::warn!("chargement de l’assistant : {e}");
                    self.show_toast("Impossible d’ouvrir l’assistant de bienvenue");
                }
            }
            UiAction::OnboardingNext | UiAction::OnboardingBack | UiAction::OnboardingSkip => {
                self.change_onboarding_step(action);
            }
            UiAction::OnboardingSelectImportSource(_)
            | UiAction::OnboardingToggleImportBookmarks
            | UiAction::OnboardingToggleImportHistory
            | UiAction::OnboardingToggleImportPasswords => {
                self.change_onboarding_import(action);
            }
            UiAction::OnboardingRunImport => self.run_onboarding_import(now),
            UiAction::OnboardingFinish => self.finish_onboarding(),
            UiAction::RequestDefaultBrowser => self.request_default_browser(),
            UiAction::ToggleLaunchAtLogin => self.toggle_launch_at_login(),
            UiAction::ToggleOsKeychainSync => {
                let s = &mut self.win.browser.settings;
                s.sync_os_keychain = !s.sync_os_keychain;
                let (on, name) = (s.sync_os_keychain, imagine_platform::os_vault_name());
                self.save_settings();
                self.show_toast(format!(
                    "Synchronisation {name} : {}",
                    if on { "activée" } else { "désactivée" }
                ));
            }
            UiAction::LookupOsKeychain => self.lookup_os_keychain(now),
            UiAction::ImportFromOsKeychain => self.import_from_os_keychain(now),
            UiAction::HoverMainSubmenu(submenu) => self
                .win
                .ui
                .set_hovered_action(Some(UiAction::HoverMainSubmenu(submenu))),
            UiAction::KeepSubmenuOpen => {}
            UiAction::ToggleWindowFullscreen => {
                self.stop_current_pip();
                if cfg!(target_os = "windows") && self.win.pre_fullscreen.is_some() {
                    self.leave_fullscreen(true);
                } else {
                    self.win
                        .set_window_fullscreen(self.win.window.fullscreen().is_none());
                }
            }
            UiAction::PrintPage => {
                self.shared
                    .tabs
                    .with_active(&self.win.browser, |r| r.print_page());
            }
            UiAction::OpenDevTools => {
                let browser = &self.win.browser;
                if self.shared.tabs.active_webview(browser).is_some() {
                    self.shared
                        .tabs
                        .with_active(browser, |r| r.toggle_devtools().map(|_| ()));
                } else {
                    self.show_toast(
                        "Ouvrez une page Web pour utiliser les outils de développement",
                    );
                }
            }
            UiAction::SavePage | UiAction::ViewPageSource | UiAction::TakeScreenshot => {
                self.run_page_tool(action);
            }
            UiAction::CreateShortcutFromActive => {
                if let Some((title, url)) = self
                    .win
                    .browser
                    .active_tab_meta()
                    .filter(|t| bookmarks::is_web_url(&t.url))
                    .map(|t| (t.title.clone(), t.url.clone()))
                {
                    if self.win.browser.add_shortcut(&title, &url).is_some() {
                        self.save_shortcuts();
                        self.show_toast("Raccourci ajouté à la page Nouvel onglet");
                    } else {
                        self.show_toast("Ce raccourci existe déjà");
                    }
                }
            }
            UiAction::OpenCustomize => {
                self.win.ui.customize_open = true;
                self.win.ui.customize_scroll_y = 0.0;
            }
            UiAction::CloseCustomize => self.win.ui.customize_open = false,
            UiAction::OpenSettingsSection(section) => {
                self.dispatch_inner(UiAction::OpenInternalPage(InternalPage::Settings));
                self.win.ui.settings_section = section;
                self.win.ui.settings_search.clear();
                self.win.ui.page_scroll_y = 0.0;
            }
            UiAction::ReopenClosedTabAt(index) => {
                if index < self.win.browser.closed_tabs.len() {
                    let closed = self.win.browser.closed_tabs.remove(index);
                    self.win.browser.closed_tabs.push(closed);
                    self.run_shortcut(ShortcutCmd::ReopenClosedTab);
                }
            }
            UiAction::BookmarkAllTabs => self.bookmark_all_tabs(now),
            UiAction::OpenHelpCenter => self.open_url_in_new_tab(page_tools::HELP_URL, now),
            UiAction::ReportIssue => self.open_url_in_new_tab(page_tools::ISSUES_URL, now),
            UiAction::OpenWhatsNew => self.open_url_in_new_tab(page_tools::RELEASES_URL, now),
            UiAction::QuitApp => self.shared.quit = true,
            UiAction::SetLayout(_)
            | UiAction::SetTheme(_)
            | UiAction::SetAccent(_)
            | UiAction::ToggleClassicTabsAutohide
            | UiAction::ToggleHomeButton
            | UiAction::ToggleDownloadsButton
            | UiAction::ToggleBookmarksBar
            | UiAction::SetBookmarksBarMode(_)
            | UiAction::ToggleChromeTranslucency
            | UiAction::SetChromeOpacity(_)
            | UiAction::ToggleNewTabShortcuts
            | UiAction::ToggleNewTabTintedBg
            | UiAction::ResetAppearanceDefaults
            | UiAction::SetSearchEngine(_)
            | UiAction::ToggleAutocompleteUrls
            | UiAction::CycleFontSize
            | UiAction::CycleDefaultZoom
            | UiAction::ToggleThirdPartyCookies
            | UiAction::CycleSafeBrowsing
            | UiAction::ToggleAlwaysHttps
            | UiAction::ToggleDoNotTrack
            | UiAction::CycleStartupBehavior
            | UiAction::ToggleRestoreTabs => self.update_preferences(action),
            UiAction::DragChromeOpacitySlider => {}
            UiAction::GoHome => self.navigate_active(InternalPage::NewTab.url()),
            UiAction::FocusSettingsSearch => self.win.ui.settings_search_focused = true,
            UiAction::CloseBookmarkPopover => {
                self.save_bookmark_popover();
            }
            UiAction::RemovePopoverBookmark => self.remove_popover_bookmark(),
            UiAction::TogglePopoverFolderMenu => {
                if let Some(popover) = self.win.ui.bookmark_popover.as_mut() {
                    popover.folder_menu_open = !popover.folder_menu_open;
                }
            }
            UiAction::SetPopoverBookmarkFolder(id) => {
                if let Some(popover) = self.win.ui.bookmark_popover.as_mut() {
                    popover.folder_id = id;
                    popover.folder_menu_open = false;
                }
            }
            UiAction::OpenBookmarkBarFolder {
                folder_id,
                anchor_x,
            } => {
                let open = self
                    .win
                    .ui
                    .open_bookmark_folder
                    .is_none_or(|(id, _)| id != folder_id);
                self.win.close_popups();
                self.win.ui.open_bookmark_folder = open.then_some((folder_id, anchor_x));
            }
            UiAction::HoverBookmarkSubfolder(id) => {
                self.win
                    .ui
                    .set_hovered_action(Some(UiAction::HoverBookmarkSubfolder(id)));
                self.retain_open_subfolder_scroll();
            }
            UiAction::OpenFolderInTabs(id) => self.open_folder_urls(id, false, now),
            UiAction::OpenFolderInNewWindow(id) => self.open_folder_urls(id, true, now),
            UiAction::ToggleSidebarFolder(id) => {
                toggle_id(&mut self.win.ui.expanded_sidebar_folders, id)
            }
            UiAction::SelectBookmarkFolder(id) => self.select_bookmark_folder(id),
            UiAction::FocusBookmarksSearch => self.win.ui.bookmarks_search_focused = true,
            UiAction::ToggleSelectBookmark(id) => {
                toggle_id(&mut self.win.ui.bookmarks_selected_ids, id)
            }
            UiAction::ToggleSelectAllBookmarks => self.toggle_select_all_bookmarks(),
            UiAction::ClearBookmarkSelection => self.clear_bookmark_selection(),
            UiAction::OpenSelectedBookmarksInTabs
            | UiAction::OpenSelectedBookmarksInNewWindow
            | UiAction::OpenSelectedBookmarksPrivate => {
                let urls = self.selected_bookmark_urls();
                let new_window = action != UiAction::OpenSelectedBookmarksInTabs;
                let private =
                    self.win.is_private || action == UiAction::OpenSelectedBookmarksPrivate;
                self.open_bookmark_urls(urls, new_window, private, now);
            }
            UiAction::CopySelectedBookmarksUrls => {
                let urls = self.selected_bookmark_urls().join("\n");
                self.dispatch_inner(UiAction::CopyText(urls));
            }
            UiAction::ToggleMoveBookmarksMenu => {
                self.win.ui.move_bookmarks_menu_open = !self.win.ui.move_bookmarks_menu_open;
                if self.win.ui.move_bookmarks_menu_open {
                    self.win.ui.page_scroll_y = 0.0;
                }
            }
            UiAction::MoveSelectedBookmarksToFolder(folder) => self.move_selected_bookmarks(folder),
            UiAction::OpenAddBookmarkModal => {
                self.win.ui.add_bookmark_modal_open = true;
                self.win.ui.add_bookmark_title.clear();
                self.win.ui.add_bookmark_url.clear();
                self.win.ui.add_bookmark_field = 0;
            }
            UiAction::CancelAddBookmarkModal => self.win.ui.add_bookmark_modal_open = false,
            UiAction::FocusAddBookmarkField(field) => self.win.ui.add_bookmark_field = field.min(1),
            UiAction::SubmitAddBookmarkModal => self.submit_add_bookmark(now),
            UiAction::OpenNewFolderModal => {
                self.win.ui.new_folder_modal_open = true;
                self.win.ui.new_folder_name.clear();
            }
            UiAction::CancelNewFolderModal => self.win.ui.new_folder_modal_open = false,
            UiAction::SubmitNewFolderModal => self.submit_new_folder(now),
            UiAction::OpenBookmarkFolderInManager(id) => {
                self.dispatch_inner(UiAction::OpenInternalPage(InternalPage::Bookmarks));
                self.select_bookmark_folder(id);
            }
            UiAction::ToggleCompactTabsPinned => {
                self.win.browser.settings.compact_tabs_pinned =
                    !self.win.browser.settings.compact_tabs_pinned;
                self.save_settings();
            }
            UiAction::ExpandCompactPill => {
                self.win.ui.compact_pill_expanded = true;
                let now = Instant::now();
                let active = self.win.browser.active_tab_meta().map(|t| (t.id, t.engine));
                let compact_active = self.win.is_compact_mode();
                let pinned = self.win.browser.settings.compact_tabs_pinned;
                self.win.compact.sync_active_tab(
                    &mut self.win.ui,
                    active,
                    compact_active,
                    pinned,
                    true,
                    now,
                    prefers_reduced_motion(),
                );
                self.dispatch_inner(UiAction::OpenOmnibox);
            }
            UiAction::DismissCompactHint => {
                self.win.browser.settings.compact_hint_dismissed = true;
                self.save_settings();
            }
        }
        self.win.dirty = true;
    }

    fn update_preferences(&mut self, action: UiAction) {
        let cycle_bookmarks_bar = action == UiAction::ToggleBookmarksBar;
        if change_preferences(&mut self.win.browser.settings, action) {
            self.save_settings();
            if cycle_bookmarks_bar {
                self.show_toast(format!(
                    "Barre de favoris : {}",
                    self.win.browser.settings.bookmarks_bar_mode.label()
                ));
            }
        }
    }

    /// Efface tout ce qui peut l'être et journalise chaque échec ; `Err` porte le premier.
    fn clear_browsing_data(&mut self) -> Result<(), String> {
        let history = confirm::erase(
            &self.shared.storage,
            &imagine_ui::PendingConfirmation::ClearBrowsingData,
        );
        let cookies = clear_imported_cookies(&self.shared.storage);
        let web_data = self.shared.tabs.clear_browsing_data(&self.win.window);
        self.shared.history_changed |= history.is_ok();
        self.shared.imported_cookies_count = self.shared.storage.count_imported_cookies();

        let errors: Vec<String> = [
            history.err().map(|e| e.to_string()),
            cookies.err().map(|e| e.to_string()),
            web_data.err().map(|e| e.to_string()),
        ]
        .into_iter()
        .flatten()
        .collect();
        for error in &errors {
            tracing::warn!("effacement des données de navigation : {error}");
        }
        errors.into_iter().next().map_or(Ok(()), Err)
    }

    fn autofill(&mut self, id: i64) {
        let Some(account) = self
            .win
            .matching_passwords
            .iter()
            .find(|meta| meta.id == id)
        else {
            return;
        };
        let Ok(Some(secret)) = self.shared.storage.reveal_password(id) else {
            return;
        };
        if self.shared.tabs.with_active(&self.win.browser, |r| {
            r.autofill_credentials(&account.username, &secret)
        }) {
            self.show_toast("Identifiants remplis");
        }
    }

    // ---------- Import & Trousseau ----------

    /// Mémorise le rapport, rafraîchit les compteurs et affiche un toast récapitulatif.
    fn finish_import(&mut self, rep: ImportReport) {
        self.shared.imported_cookies_count = self.shared.storage.count_imported_cookies();
        self.show_toast(format!(
            "Import {} : {}, {}, {}",
            rep.source_label,
            counted(
                rep.history_imported,
                "page d’historique",
                "pages d’historique"
            ),
            counted(rep.bookmarks_imported, "favori", "favoris"),
            counted(rep.passwords_imported, "mot de passe", "mots de passe"),
        ));
        self.shared.last_import_report = Some(rep);
    }

    fn read_picked_file(&mut self, title: &str, exts: &[&str]) -> Option<String> {
        match pick_import_file(title, exts) {
            Ok(contents) => contents,
            Err(e) => {
                tracing::warn!("lecture du fichier d’import : {e}");
                self.show_toast("Lecture du fichier impossible");
                None
            }
        }
    }

    fn import_passwords_csv(&mut self, now: u64) {
        let Some(txt) = self.read_picked_file("Importer des mots de passe (CSV)", &["csv"]) else {
            return;
        };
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
                self.show_toast(counted(n, "mot de passe importé", "mots de passe importés"));
            }
            Err(e) => {
                tracing::warn!("import CSV : {e}");
                self.show_toast("CSV invalide : import impossible");
            }
        }
    }

    fn import_cookies_file(&mut self) {
        let Some(txt) = self.read_picked_file("Importer des cookies", &["txt", "json"]) else {
            return;
        };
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
                self.show_toast(counted(n, "cookie importé", "cookies importés"));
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
        let url = self
            .win
            .browser
            .active_tab_meta()
            .map(|t| t.url.clone())
            .unwrap_or_default();
        let origin = origin_of(&url);
        if origin.is_empty() {
            self.show_toast("Ouvrez d’abord un site Web");
            return;
        }
        match imagine_platform::os_vault_lookup(&url) {
            Ok(found) if !found.is_empty() => {
                let (user, secret) = found[0].clone();
                if let Err(e) = self
                    .shared
                    .storage
                    .save_password(&origin, &user, &secret, now)
                {
                    tracing::warn!("copie dans le coffre local : {e}");
                }
                self.shared.tabs.with_active(&self.win.browser, |r| {
                    r.autofill_credentials(&user, &secret)
                });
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
                self.show_toast("Utilisez « Clé » sur un site ou l’import CSV Apple Passwords");
            }
            Ok(list) => {
                let n = list
                    .iter()
                    .filter(|(origin, user, pass)| {
                        self.shared
                            .storage
                            .save_password(origin, user, pass, now)
                            .is_ok()
                    })
                    .count();
                if let Err(e) = self.shared.storage.checkpoint() {
                    tracing::warn!("checkpoint après import du trousseau : {e}");
                }
                self.shared.last_import_report = Some(ImportReport {
                    source_label: name.to_string(),
                    history_imported: 0,
                    bookmarks_imported: 0,
                    passwords_imported: n,
                    cookies_imported: 0,
                    warnings: Vec::new(),
                });
                self.show_toast(format!(
                    "{} depuis {name}",
                    counted(n, "mot de passe importé", "mots de passe importés")
                ));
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
        let cookies = self
            .shared
            .storage
            .cookies_for_host(&host)
            .unwrap_or_default();
        if !cookies.is_empty() {
            self.shared
                .tabs
                .with_tab(tab, |r| r.inject_cookies(&cookies));
        }
    }

    // ---------- Rendu ----------

    fn build(&self, inline: bool, w: f32, h: f32) -> FrameOutput {
        self.build_with_floating(inline, w, h, false, false)
    }

    fn build_with_floating(
        &self,
        inline: bool,
        w: f32,
        h: f32,
        floating_separate_layer: bool,
        native_glass_active: bool,
    ) -> FrameOutput {
        let readers = self.win.pane_readers();
        build_frame(&self.render_input(
            inline,
            (w, h),
            floating_separate_layer,
            native_glass_active,
            &readers,
        ))
    }

    fn render_input<'frame>(
        &'frame self,
        inline: bool,
        (w, h): (f32, f32),
        floating_separate_layer: bool,
        native_glass_active: bool,
        readers: &'frame PaneReaders<'_>,
    ) -> RenderInput<'frame> {
        RenderInput {
            browser: &self.win.browser,
            ui: &self.win.ui,
            theme: self.win.resolved_theme(),
            chrome_translucent_effective: self.win.browser.settings.chrome_translucent
                && self.win.chrome_backdrop_supported
                && self.win.surface.transparent,
            platform: PlatformChrome::current(),
            memory: self.shared.memory,
            reader_doc: self.shared.tabs.reader_doc(self.win.browser.active_tab),
            pane_reader_docs: &readers.docs,
            pane_reader_scrolls: &readers.scrolls,
            width: w,
            height: h,
            resize_inset: self.win.resize_inset(),
            inline_overlay: inline,
            overlay_opaque: self.win.overlay_opaque
                || (self.win.overlay_failed
                    && self.win.ui.split_drop_edge.is_some()
                    && !self.win.wants_overlay()),
            floating_separate_layer,
            native_glass_active,
            data: imagine_ui::PageData {
                active_bookmarked: self.win.active_bookmarked,
                matching_passwords: &self.win.matching_passwords,
                history: &self.win.history_cache,
                bookmarks: &self.shared.bookmarks,
                bookmark_folders: &self.shared.bookmark_folders,
                passwords: &self.win.passwords_cache,
                downloads: &self.shared.downloads,
                detected_browsers: &self.win.detected_browsers,
                last_import_report: self.shared.last_import_report.as_ref(),
                imported_cookies_count: self.shared.imported_cookies_count,
                os_vault_name: imagine_platform::os_vault_name(),
            },
        }
    }

    fn redraw(&mut self, el: &ActiveEventLoop) -> Result<(), String> {
        self.win.dirty = false;
        let window_fullscreen = self.win.window.fullscreen().is_some();
        if window_fullscreen != self.win.window_fullscreen {
            self.win.window_fullscreen = window_fullscreen;
            self.stop_current_pip();
        }
        self.win.sync_video_presence();
        self.win.ui.reduce_transparency = prefers_reduced_transparency();
        let size = self.win.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return Ok(());
        }
        let scale = self.win.window.scale_factor();
        let (w, h) = (
            (f64::from(size.width) / scale) as f32,
            (f64::from(size.height) / scale) as f32,
        );

        let ui = &mut self.win.ui;
        if ui.omnibox_from_newtab
            && !self.win.browser.active_tab_meta().is_some_and(|tab| {
                tab.engine == EngineKind::Native
                    && (tab.url.is_empty()
                        || InternalPage::from_url(&tab.url) == Some(InternalPage::NewTab))
            })
        {
            ui.close_omnibox();
        }
        if ui.omnibox_open {
            let font = imagine_ui::layout::omnibox_input_font_size(&self.win.browser, ui);
            ui.omnibox_cursor_x_px = self.shared.gpu.measure_text_width(
                ui.omnibox_text_before_cursor(),
                font,
                FontWeight::Regular,
            );
        }

        // Recherche dans la page et bannière mot de passe sont dockées dans la chrome : seuls
        // l'omnibox et le menu utilisent l'overlay.
        let onboarding = self.win.ui.onboarding.is_some();
        let wants_overlay =
            !onboarding && !self.win.ui.content_fullscreen && self.win.wants_overlay();
        let active_is_webview =
            !onboarding && self.shared.tabs.active_is_webview(&self.win.browser);
        let split = !onboarding
            && !self.win.ui.content_fullscreen
            && self.win.browser.active_split_group().is_some();
        let visible_tabs = self.win.browser.visible_tabs();
        let visible_has_webview = if split {
            visible_tabs.iter().any(|&id| {
                self.win
                    .browser
                    .tab(id)
                    .is_some_and(|tab| tab.engine == EngineKind::WebView)
            })
        } else {
            active_is_webview
        };
        let drag_overlays_allowed =
            !onboarding && !self.win.ui.content_fullscreen && !wants_overlay;
        let split_drop_preview = drag_overlays_allowed && self.win.ui.split_drop_edge.is_some();
        let tab_drag_overlay = tab_drag_overlay_active(drag_overlays_allowed, &self.win.ui);
        let drag_overlay = drag_overlays_allowed
            && (tab_drag_overlay
                || self.win.ui.bookmark_drag.is_some()
                || self.win.ui.split_dragging_divider.is_some());
        let overlay_requested = wants_overlay || drag_overlay;
        if self.win.bookmark_animation_active() {
            self.win.advance_bookmark_animation(Duration::ZERO);
        }

        let compact_wanted = self.win.is_compact_mode();
        {
            self.win.refresh_compact_idle_inputs();
            let active = self.win.browser.active_tab_meta().map(|t| (t.id, t.engine));
            self.win.compact.sync_active_tab(
                &mut self.win.ui,
                active,
                compact_wanted,
                self.win.browser.settings.compact_tabs_pinned,
                wants_overlay,
                Instant::now(),
                prefers_reduced_motion(),
            );
        }

        #[cfg(target_os = "macos")]
        let mut floating_separate_layer = if compact_wanted {
            if self.ensure_macos_floating(w, h, size, scale) {
                true
            } else {
                if visible_has_webview {
                    self.win.ui.compact_force_classic = true;
                }
                false
            }
        } else {
            false
        };

        #[cfg(target_os = "windows")]
        let mut floating_separate_layer = if compact_wanted && visible_has_webview {
            if self.ensure_windows_floating(el, size, scale) {
                true
            } else {
                self.win.ui.compact_force_classic = true;
                false
            }
        } else {
            false
        };

        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let mut floating_separate_layer = false;

        let mut native_glass_active = cfg!(target_os = "macos") && floating_separate_layer;

        for id in visible_tabs {
            if let Some(tab) = self
                .win
                .browser
                .tab(id)
                .filter(|tab| tab.engine == EngineKind::Reader)
            {
                self.win
                    .reader_scrolls
                    .entry(id)
                    .or_insert(tab.scroll_y as f32);
                if let Some(doc) = self.shared.tabs.reader_doc(Some(id)) {
                    self.win
                        .reader_docs
                        .entry(id)
                        .or_insert_with(|| doc.clone());
                }
            }
        }
        let reduce_motion = prefers_reduced_motion();
        let now = Instant::now();
        if self.win.split_transition.is_some() {
            self.win.split_anim.cancel(&mut self.win.ui);
        } else {
            self.win
                .split_anim
                .step(&mut self.win.ui, now, reduce_motion);
        }
        let readers = self.win.pane_readers();
        let mut input = self.render_input(
            false,
            (w, h),
            floating_separate_layer,
            native_glass_active,
            &readers,
        );
        let detached_pip = self.detached_pip_tab();
        let pip_can_cover_overlay = overlay_requested
            && !active_is_webview
            && !self.win.overlay_failed
            && self.win.ui.pip_tab.is_some()
            && pip_target(
                &self.win.browser,
                &self.win.ui,
                imagine_ui::layout::content_bounds(&input),
                detached_pip,
            )
            .is_some();
        let mac_floating_covers_overlay = cfg!(target_os = "macos")
            && overlay_requested
            && floating_separate_layer
            && !self.win.overlay_failed;
        let split_drop_window = tab_drag_overlay && !self.win.overlay_opaque;
        let use_window = use_overlay_window(
            overlay_requested && (!tab_drag_overlay || split_drop_window),
            visible_has_webview,
            pip_can_cover_overlay || mac_floating_covers_overlay || split_drop_window,
            self.win.overlay_failed,
        );
        let mut inline = overlay_requested && !use_window && !tab_drag_overlay;
        if inline && floating_separate_layer {
            floating_separate_layer = false;
            native_glass_active = false;
            input.floating_separate_layer = false;
            input.native_glass_active = false;
        }
        input.inline_overlay = inline;
        let mut out = build_frame(&input);
        if let Some(transition) = self.win.split_transition.take() {
            let to = split_frame_rects(&out, self.win.browser.active_tab, None);
            self.win
                .split_anim
                .start(&transition.from, &to, transition.spawn, now, reduce_motion);
            if self
                .win
                .split_anim
                .step(&mut self.win.ui, now, reduce_motion)
                .0
            {
                out = self.build_with_floating(
                    inline,
                    w,
                    h,
                    floating_separate_layer,
                    native_glass_active,
                );
            }
        }
        if use_window {
            let was_opaque = self.win.overlay_opaque;
            let mut ok = out.overlay_rect.is_some_and(|rect| {
                self.ensure_overlay(
                    el,
                    rect,
                    &out.overlay_panels,
                    scale,
                    out.overlay_pointer_passthrough,
                )
            });
            if ok && self.win.overlay_opaque != was_opaque {
                out = self.build_with_floating(
                    inline,
                    w,
                    h,
                    floating_separate_layer,
                    native_glass_active,
                );
                if tab_drag_overlay && self.win.overlay_opaque {
                    // Le repli de l'aperçu Split est dessiné dans la fenêtre principale.
                    self.destroy_overlay();
                    self.win.overlay_opaque = true;
                } else {
                    ok = out.overlay_rect.is_some_and(|rect| {
                        self.ensure_overlay(
                            el,
                            rect,
                            &out.overlay_panels,
                            scale,
                            out.overlay_pointer_passthrough,
                        )
                    });
                }
            }
            if !ok && (!drag_overlay || out.overlay_rect.is_some()) {
                self.win.overlay_failed = true;
                self.destroy_overlay();
                inline = !tab_drag_overlay;
                tracing::warn!(
                    split_drop_preview,
                    inline,
                    "overlay transparent indisponible"
                );
                if inline && floating_separate_layer {
                    floating_separate_layer = false;
                    native_glass_active = false;
                }
                out = self.build_with_floating(
                    inline,
                    w,
                    h,
                    floating_separate_layer,
                    native_glass_active,
                );
            } else if !ok {
                self.destroy_overlay();
            }
        } else {
            self.destroy_overlay();
        }

        if self.win.ui.pip_custom_rect.is_some()
            && self.win.last_frame.as_ref().map(|frame| frame.content_rect)
                != Some(out.content_rect)
        {
            let rect = imagine_ui::resolve_pip_rect(
                out.content_rect,
                self.win.ui.pip_corner,
                self.win.ui.pip_custom_rect,
                self.win.ui.pip_aspect,
            );
            if rect.width > 0.0 {
                self.win.ui.pip_custom_rect = Some(rect);
            }
        }
        let mut pip_target = pip_target(
            &self.win.browser,
            &self.win.ui,
            out.content_rect,
            detached_pip,
        );
        // En repli inline, la WebView native couvrirait les menus.
        let hide = overlay_requested && (visible_has_webview || pip_target.is_some()) && inline;
        if hide {
            pip_target = None;
        }
        if pip_target.is_none() {
            self.win.pip_drag = None;
        }
        if !onboarding {
            let active = self.win.browser.active_tab;
            let single = active.map(|id| {
                (
                    id,
                    self.win
                        .ui
                        .split_animated_panes
                        .get(&id)
                        .copied()
                        .unwrap_or(out.content_rect),
                )
            });
            let panes = if out.split_active {
                &out.pane_webview_rects[..]
            } else {
                single.as_slice()
            };
            self.created_webview = self.shared.tabs.sync_visible(
                &mut self.win.browser,
                &self.win.window,
                panes,
                active,
                pip_target,
                detached_pip,
                hide,
                self.win.is_private,
            );
        }
        // `set_bounds` sur la WebView peut lui redonner le focus : on le reprend après coup.
        if self.win.focus_chrome_pending {
            self.win.focus_chrome_pending = false;
            if self.win.ui.find_open
                || self.win.ui.omnibox_open
                || self.win.ui.menu_open
                || self.win.ui.bookmark_popover.is_some()
                || self.win.ui.pending_confirmation.is_some()
                || !active_is_webview
            {
                imagine_platform::focus_chrome(&self.win.window);
            }
        }

        #[cfg(target_os = "macos")]
        if out.compact_active && floating_separate_layer {
            let dark = self.win.resolved_theme() == imagine_core::ResolvedTheme::Dark;
            let backdrop_kind = if self.win.browser.settings.chrome_translucent
                && self.win.browser.settings.chrome_opacity < imagine_core::MAX_CHROME_OPACITY
                && !self.win.ui.reduce_transparency
            {
                imagine_platform::FloatingBackdrop::Glass
            } else {
                imagine_platform::FloatingBackdrop::None
            };
            if let Some(floating) = self.win.floating.as_mut() {
                floating.layer.set_visible(true);
                floating.visible = true;
                floating.layer.bring_to_front();
                let hit_regions = to_floating_regions(&out.floating_hit_regions);
                floating.layer.set_hit_regions(&hit_regions);
                let backdrop_regions = to_floating_regions(&out.floating_backdrop_regions);
                floating
                    .layer
                    .set_backdrop_regions(&backdrop_regions, backdrop_kind, dark);
            }
        } else {
            self.win.hide_floating_layer();
        }

        #[cfg(target_os = "windows")]
        if out.compact_active && floating_separate_layer {
            if let Some(floating) = self.win.floating_overlay.as_mut() {
                let base_regions = to_floating_regions(&out.floating_hit_regions);
                let mut regions = if floating.surface.transparent {
                    imagine_platform::floating::expand_transparent_floating_regions(
                        &base_regions,
                        w,
                        h,
                    )
                } else {
                    base_regions
                };
                if !self.win.browser.settings.compact_tabs_pinned {
                    regions.push(FloatingRegion {
                        x: 0.0,
                        y: 0.0,
                        width: w,
                        height: imagine_ui::COMPACT_TOP_EDGE_TRIGGER_H,
                        radius: 0.0,
                    });
                }
                let scale_changed = (floating.scale - scale).abs() > 1e-4;
                if scale_changed || floating.regions != regions {
                    imagine_platform::set_floating_overlay_hit_regions(
                        &floating.window,
                        &regions,
                        scale as f32,
                    );
                    floating.regions = regions;
                    floating.scale = scale;
                }
                imagine_platform::bind_owner_floating_overlay(
                    &self.win.window,
                    Some(&floating.window),
                );
                if !floating.visible {
                    floating.window.set_visible(true);
                    floating.visible = true;
                }
            }
        } else {
            self.win.hide_floating_layer();
        }

        self.win.sync_window_buttons(
            out.compact_active || out.classic_tabs_autohide,
            out.compact_tabs_visible,
        );

        if std::iter::once(&out.main_list)
            .chain(out.overlay_list.as_ref())
            .chain(out.floating_list.as_ref())
            .flat_map(|list| list.images.iter().chain(&list.overlay_images))
            .any(|image| image.id == ImageId::Mascot)
        {
            self.shared.ensure_mascot_texture()?;
        }
        self.shared.sync_window_favicons(&self.win.browser);
        let main_res = self
            .shared
            .gpu
            .render(&mut self.win.surface, &out.main_list, scale as f32);
        #[cfg(target_os = "macos")]
        if out.compact_active && floating_separate_layer {
            if let (Some(floating), Some(list)) =
                (self.win.floating.as_mut(), out.floating_list.as_ref())
            {
                if let Err(e) = self
                    .shared
                    .gpu
                    .render(&mut floating.surface, list, scale as f32)
                {
                    tracing::warn!("rendu couche flottante : {e}");
                }
            }
        }
        #[cfg(target_os = "windows")]
        if out.compact_active && floating_separate_layer {
            if let (Some(floating), Some(list)) = (
                self.win.floating_overlay.as_mut(),
                out.floating_list.as_ref(),
            ) {
                if let Err(e) = self
                    .shared
                    .gpu
                    .render(&mut floating.surface, list, scale as f32)
                {
                    tracing::warn!("rendu overlay flottant : {e}");
                }
            }
        }
        if let (Some(o), Some(list)) = (self.win.overlay.as_mut(), out.overlay_list.as_ref()) {
            if let Err(e) = self.shared.gpu.render(&mut o.surface, list, scale as f32) {
                tracing::warn!("rendu overlay : {e}");
            }
        }
        if let Some(panel) = out.customize_panel_rect {
            self.win.ui.customize_scroll_y = self
                .win
                .ui
                .customize_scroll_y
                .clamp(0.0, imagine_ui::customize::customize_scroll_limit(panel));
        }
        if !onboarding
            && self.active_page() == Some(InternalPage::Settings)
            && !self.win.ui.content_fullscreen
        {
            self.win.ui.page_scroll_y = self.win.ui.page_scroll_y.clamp(
                0.0,
                imagine_ui::pages::settings_scroll_limit(out.content_rect),
            );
        }
        // Seule la géométrie interactive est relue. Libère aussi la capacité des listes.
        out.main_list = Default::default();
        out.overlay_list = None;
        out.floating_list = None;
        self.win.frame_tab = self.win.browser.active_tab;
        self.win.tab_drop_content = out.tab_drop_content;
        self.win.last_frame = Some(out);
        if self.win.bookmark_animation_active()
            || self.win.compact.is_animating()
            || self.win.split_anim.is_animating()
        {
            // Le rendu VSync cadence l'animation même si le réveil de la boucle est tardif.
            self.win.window.request_redraw();
        }
        main_res.map_err(|e| e.to_string())
    }

    #[cfg(target_os = "macos")]
    fn ensure_macos_floating(
        &mut self,
        w: f32,
        h: f32,
        size: PhysicalSize<u32>,
        scale: f64,
    ) -> bool {
        if self.win.floating_failed {
            return false;
        }
        let scale_f = scale as f32;
        if let Some(floating) = self.win.floating.as_mut() {
            if floating.surface.config.width != size.width
                || floating.surface.config.height != size.height
                || (floating.scale - scale_f).abs() > 1e-3
                || (floating.logical_size.0 - w).abs() > 0.5
                || (floating.logical_size.1 - h).abs() > 0.5
            {
                floating.layer.resize(w, h, scale_f);
                self.shared
                    .gpu
                    .resize_surface(&mut floating.surface, size.width, size.height);
                floating.logical_size = (w, h);
                floating.scale = scale_f;
            }
            return true;
        }
        let Some(layer) = imagine_platform::FloatingLayer::new(&self.win.window) else {
            tracing::warn!("création de FloatingLayer macOS impossible");
            self.win.floating_failed = true;
            return false;
        };
        layer.resize(w, h, scale_f);
        let Some((raw_display, raw_window)) = layer.raw_handles() else {
            tracing::warn!("handles Metal de FloatingLayer indisponibles");
            self.win.floating_failed = true;
            return false;
        };
        // SAFETY: `layer` est stocké dans `FloatingSurface` APRÈS `surface` (ordre de drop garanti)
        // et `FloatingSurface` est détruit avant `self.win.window`.
        let res = unsafe {
            self.shared.gpu.create_surface_unsafe(
                raw_display,
                raw_window,
                size.width.max(1),
                size.height.max(1),
                true,
            )
        };
        match res {
            Ok(surface) => {
                self.win.floating = Some(FloatingSurface {
                    surface,
                    layer,
                    logical_size: (w, h),
                    scale: scale_f,
                    visible: false,
                });
                true
            }
            Err(e) => {
                tracing::warn!("surface GPU flottante macOS impossible : {e}");
                self.win.floating_failed = true;
                false
            }
        }
    }

    #[cfg(target_os = "windows")]
    fn ensure_windows_floating(
        &mut self,
        el: &ActiveEventLoop,
        size: PhysicalSize<u32>,
        scale: f64,
    ) -> bool {
        if self.win.floating_failed {
            return false;
        }
        let Ok(pos) = self.win.window.inner_position() else {
            return false;
        };
        let size = PhysicalSize::new(size.width.max(1), size.height.max(1));
        if let Some(floating) = self.win.floating_overlay.as_mut() {
            if floating.size != size {
                let _ = floating.window.request_inner_size(size);
                self.shared
                    .gpu
                    .resize_surface(&mut floating.surface, size.width, size.height);
                floating.size = size;
            }
            if floating.pos != pos {
                floating.window.set_outer_position(Position::Physical(pos));
                floating.pos = pos;
            }
            return true;
        }
        use winit::platform::windows::WindowAttributesExtWindows;
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

        let Ok(handle) = self.win.window.window_handle() else {
            self.win.floating_failed = true;
            return false;
        };
        let RawWindowHandle::Win32(raw) = handle.as_raw() else {
            self.win.floating_failed = true;
            return false;
        };
        let attrs = Window::default_attributes()
            .with_title("")
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_active(false)
            .with_visible(false)
            .with_inner_size(size)
            .with_position(Position::Physical(pos))
            .with_skip_taskbar(true)
            .with_owner_window(raw.hwnd.get())
            .with_undecorated_shadow(false)
            .with_no_redirection_bitmap(true);
        let win = match el.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                tracing::warn!("fenêtre overlay flottante Windows : {e}");
                self.win.floating_failed = true;
                return false;
            }
        };
        attach_overlay_window(&self.win.window, &win);
        match self.shared.gpu.create_surface(Arc::clone(&win), true) {
            Ok(surface) => {
                imagine_platform::bind_owner_floating_overlay(&self.win.window, Some(&win));
                self.win.floating_overlay = Some(FloatingOverlayWin {
                    surface,
                    window: win,
                    pos,
                    size,
                    scale,
                    regions: Vec::new(),
                    visible: false,
                });
                true
            }
            Err(e) => {
                tracing::warn!("surface overlay flottante Windows : {e}");
                detach_overlay_window(&self.win.window, &win);
                self.win.floating_failed = true;
                false
            }
        }
    }

    fn ensure_overlay(
        &mut self,
        el: &ActiveEventLoop,
        rect: Rect,
        panels: &[(Rect, f32)],
        scale: f64,
        pointer_passthrough: bool,
    ) -> bool {
        let Ok(ip) = self.win.window.inner_position() else {
            return false;
        };
        let pos = PhysicalPosition::new(
            ip.x + (f64::from(rect.x) * scale).round() as i32,
            ip.y + (f64::from(rect.y) * scale).round() as i32,
        );
        let size = PhysicalSize::new(
            ((f64::from(rect.width) * scale).ceil() as u32).max(1),
            ((f64::from(rect.height) * scale).ceil() as u32).max(1),
        );
        let clip_panels = || {
            panels
                .iter()
                .map(|(r, radius)| (r.x, r.y, r.width, r.height, *radius))
                .collect::<Vec<_>>()
        };
        if let Some(o) = self.win.overlay.as_mut() {
            let scale_changed = o.scale != scale;
            if o.surface.config.width != size.width || o.surface.config.height != size.height {
                let _ = o.window.request_inner_size(size);
                self.shared
                    .gpu
                    .resize_surface(&mut o.surface, size.width, size.height);
            }
            if self.win.overlay_opaque {
                let panels = clip_panels();
                if scale_changed || o.clip_panels != panels {
                    imagine_platform::set_overlay_clip_regions(&o.window, &panels, scale);
                    o.clip_panels = panels;
                }
            }
            #[cfg(not(target_os = "windows"))]
            if o.pointer_passthrough != pointer_passthrough {
                let _ = o.window.set_cursor_hittest(!pointer_passthrough);
                o.pointer_passthrough = pointer_passthrough;
            }
            o.scale = scale;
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
            .with_inner_size(size)
            .with_position(Position::Physical(pos));
        #[cfg(target_os = "windows")]
        let attrs = {
            use winit::platform::windows::WindowAttributesExtWindows;
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

            let Ok(handle) = self.win.window.window_handle() else {
                return false;
            };
            let RawWindowHandle::Win32(raw) = handle.as_raw() else {
                return false;
            };
            attrs
                .with_skip_taskbar(true)
                .with_owner_window(raw.hwnd.get())
                .with_undecorated_shadow(false)
                .with_no_redirection_bitmap(true)
        };
        let win = match el.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                tracing::warn!("fenêtre overlay : {e}");
                return false;
            }
        };
        attach_overlay_window(&self.win.window, &win);
        // Win32 conserve la capture de souris du parent pendant ces gestes. Changer
        // le hit-test via winit modifierait le style de la surface de composition.
        #[cfg(not(target_os = "windows"))]
        if pointer_passthrough {
            let _ = win.set_cursor_hittest(false);
        }
        match self.shared.gpu.create_surface(Arc::clone(&win), true) {
            Ok(surface) => {
                self.win.overlay_opaque = !surface.transparent;
                let panels = if self.win.overlay_opaque {
                    let panels = clip_panels();
                    imagine_platform::set_overlay_clip_regions(&win, &panels, scale);
                    panels
                } else {
                    Vec::new()
                };
                self.win.overlay = Some(OverlayWin {
                    surface,
                    window: win,
                    pos,
                    scale,
                    clip_panels: panels,
                    #[cfg(not(target_os = "windows"))]
                    pointer_passthrough,
                });
                if !pointer_passthrough {
                    self.win.window.focus_window();
                }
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
        let was_focused = self
            .win
            .overlay
            .as_ref()
            .is_some_and(|o| o.window.has_focus());
        self.win.destroy_overlay();
        if was_focused {
            self.win.window.focus_window();
        }
    }
}

fn split_inner(content: Rect) -> SplitRect {
    let dx = SPLIT_PANE_PAD.min(content.width / 2.0);
    let dy = SPLIT_PANE_PAD.min(content.height / 2.0);
    SplitRect {
        x: content.x + dx,
        y: content.y + dy,
        width: content.width - 2.0 * dx,
        height: content.height - 2.0 * dy,
    }
}

fn split_divider_cursor(kind: SplitDividerKind) -> CursorIcon {
    match kind {
        SplitDividerKind::Vertical => CursorIcon::EwResize,
        SplitDividerKind::Horizontal => CursorIcon::NsResize,
        SplitDividerKind::Cross => CursorIcon::Move,
    }
}

fn split_frame_rects(
    frame: &FrameOutput,
    active: Option<TabId>,
    single: Option<Rect>,
) -> Vec<(TabId, Rect)> {
    if frame.split_active {
        frame.pane_rects.clone()
    } else {
        active
            .into_iter()
            .map(|tab| (tab, single.unwrap_or(frame.content_rect)))
            .collect()
    }
}

fn split_reader_at(
    browser: &BrowserState,
    panes: &[(TabId, Rect)],
    point: (f32, f32),
) -> Option<TabId> {
    let &(id, _) = panes
        .iter()
        .rev()
        .find(|&&(_, rect)| contains(rect, point))?;
    browser
        .tab(id)
        .is_some_and(|tab| tab.engine == EngineKind::Reader)
        .then_some(id)
}

fn toggle_split_selection(selection: &mut Vec<TabId>, active: Option<TabId>, tab: TabId) {
    if selection.is_empty() {
        selection.extend(active);
    }
    if let Some(index) = selection.iter().position(|&id| id == tab) {
        selection.remove(index);
    } else if selection.len() < 4 {
        selection.push(tab);
    }
}

fn find_opacity_slider_track(tracks: &[Rect], point: (f32, f32)) -> Option<Rect> {
    let (x, y) = point;
    tracks
        .iter()
        .copied()
        .filter(|t| x >= t.x - 24.0 && x <= t.x + t.width + 24.0)
        .min_by(|a, b| {
            let da = ((a.y + a.height * 0.5) - y).abs();
            let db = ((b.y + b.height * 0.5) - y).abs();
            da.total_cmp(&db)
        })
        .or_else(|| tracks.first().copied())
}

fn update_pip_aspect(
    ui: &mut UiState,
    tab: TabId,
    width: u32,
    height: u32,
    content: Option<Rect>,
) -> bool {
    if ui.pip_tab != Some(tab) {
        return false;
    }
    let aspect = imagine_ui::normalize_pip_aspect(width as f32 / height as f32);
    if ui.pip_aspect == aspect {
        return false;
    }
    ui.pip_aspect = aspect;
    if let (Some(content), Some(rect)) = (content, ui.pip_custom_rect) {
        let adapted = imagine_ui::resolve_pip_rect(content, ui.pip_corner, Some(rect), aspect);
        if adapted.width > 0.0 {
            ui.pip_custom_rect = Some(adapted);
        }
    }
    true
}

fn pip_action_command(
    pip_tab: Option<TabId>,
    tab: TabId,
    action: PipAction,
) -> Option<WindowCommand> {
    match action {
        PipAction::ToggleDetach if pip_tab == Some(tab) => {
            Some(WindowCommand::TogglePipDetach(tab))
        }
        _ => None,
    }
}

fn pip_target(
    browser: &BrowserState,
    ui: &UiState,
    content: Rect,
    detached_pip: Option<TabId>,
) -> Option<(TabId, Rect)> {
    let tab = ui.pip_tab?;
    if detached_pip == Some(tab)
        || browser.visible_tabs().contains(&tab)
        || !browser
            .tab(tab)
            .is_some_and(|t| t.engine == EngineKind::WebView)
        || ui.content_fullscreen
        || ui.onboarding.is_some()
    {
        return None;
    }
    let default = imagine_ui::pip_rect_for_aspect(content, ui.pip_corner, ui.pip_aspect);
    // Le rectangle interactif est déjà borné pour ce contenu. Un déplacement
    // conserve notamment une taille initiale inférieure au minimum de resize.
    (default.width > 0.0).then_some((tab, ui.pip_custom_rect.unwrap_or(default)))
}

fn tab_drag_overlay_active(drag_overlays_allowed: bool, ui: &UiState) -> bool {
    drag_overlays_allowed
        && (ui.split_drop_edge.is_some()
            || (ui.dragging_tab.is_some() && ui.split_drop_cursor.is_some()))
}

fn use_overlay_window(
    requested: bool,
    active_is_webview: bool,
    pip_visible: bool,
    failed: bool,
) -> bool {
    requested && (active_is_webview || pip_visible) && !failed
}

impl WinState {
    /// Saisie, glissement ou panneau en cours : l'inactivité de la barre URL est suspendue.
    fn refresh_compact_idle_inputs(&mut self) {
        let blocked = self.ui.find_open
            || self.ui.customize_open
            || self.ui.bookmark_drag.is_some()
            || self.ui.split_dragging_divider.is_some()
            || self.dragging_split_divider.is_some();
        self.compact.set_idle_input_blocked(blocked);
    }

    /// Activité réelle sans position (molette Reader) : reporte l'inactivité ou réaffiche la barre.
    fn note_compact_activity(&mut self, now: Instant) {
        if !self.is_compact_mode() {
            return;
        }
        self.refresh_compact_idle_inputs();
        let pinned = self.browser.settings.compact_tabs_pinned;
        let overlay_open = self.wants_overlay();
        self.dirty |= self.compact.on_activity(
            &mut self.ui,
            pinned,
            overlay_open,
            now,
            prefers_reduced_motion(),
        );
    }

    fn tick_compact(&mut self, now: Instant) -> CompactTickOutput {
        self.refresh_compact_idle_inputs();
        // Détecte changement d'onglet/moteur/mode même sans événement dédié.
        // Mode, épinglage et menus ne dépendent pas de l'état compact : calculés une seule fois.
        let active_tab = self.browser.active_tab_meta().map(|t| (t.id, t.engine));
        let compact_mode = self.is_compact_mode();
        let reveal_mode = self.tabs_reveal_mode();
        let pinned = self.tabs_reveal_pinned();
        let overlay_open = self.tabs_reveal_overlay_open();
        let reduce_motion = prefers_reduced_motion();
        if Self::classic_omnibox_blocks_tab_reveal(&self.ui, reveal_mode && !compact_mode)
            && self.compact.needs_cursor_tracking(&self.ui, pinned)
        {
            // L'omnibox peut s'ouvrir au clavier alors que le délai de survol est déjà armé.
            self.dirty |=
                self.compact
                    .hide_tabs_immediately(&mut self.ui, overlay_open, now, reduce_motion);
        }
        // Inactivité et pastille : Compact seulement. Révélation des onglets : Compact et Classique masqué.
        self.dirty |= self.compact.sync_active_tab(
            &mut self.ui,
            active_tab,
            compact_mode,
            pinned,
            overlay_open,
            now,
            reduce_motion,
        );
        let keep = self
            .last_frame
            .as_ref()
            .map_or(&[][..], |frame| frame.compact_hover_keep_rects.as_slice());
        let tick = self.compact.tick(
            &mut self.ui,
            reveal_mode,
            pinned,
            overlay_open,
            keep,
            now,
            reduce_motion,
        );
        self.dirty |= tick.dirty;
        tick
    }

    fn is_compact_mode(&self) -> bool {
        self.browser.settings.layout == LayoutMode::Compact
            && !self.ui.compact_force_classic
            && self.ui.onboarding.is_none()
            && !self.ui.content_fullscreen
    }

    /// Disposition Classique dont la rangée d'onglets est masquée (même règle que le rendu).
    pub(crate) fn is_classic_autohide_mode(&self) -> bool {
        imagine_ui::layout::classic_tabs_autohide_active(&self.browser, &self.ui)
    }

    /// La rangée d'onglets se révèle au bord haut : Compact, ou Classique à onglets masqués.
    pub(crate) fn tabs_reveal_mode(&self) -> bool {
        self.is_compact_mode() || self.is_classic_autohide_mode()
    }

    /// L'épinglage n'existe qu'en Compact : en Classique masqué la rangée se masque toujours.
    pub(crate) fn tabs_reveal_pinned(&self) -> bool {
        self.is_compact_mode() && self.browser.settings.compact_tabs_pinned
    }

    fn classic_omnibox_blocks_tab_reveal(ui: &UiState, classic_autohide: bool) -> bool {
        classic_autohide && ui.omnibox_open && !ui.compact_tabs_revealed
    }

    /// La saisie et les menus maintiennent la rangée déjà révélée.
    fn tabs_reveal_overlay_open(&self) -> bool {
        self.wants_overlay()
    }

    fn sync_window_buttons(&mut self, compact_active: bool, tabs_visible: bool) {
        let desired = !compact_active || tabs_visible;
        if let Some(visible) = self.compact.take_window_buttons_update(desired) {
            let animate = compact_active && !prefers_reduced_motion();
            set_window_buttons_visible(&self.window, visible, animate);
        }
    }

    fn bring_floating_to_front(&self) {
        #[cfg(target_os = "macos")]
        if let Some(floating) = &self.floating {
            if floating.visible {
                floating.layer.bring_to_front();
            }
        }
    }

    fn resize_floating(&mut self, size: PhysicalSize<u32>, scale: f64, gpu: &GpuContext) {
        #[cfg(target_os = "macos")]
        if let Some(floating) = self.floating.as_mut() {
            if size.width > 0 && size.height > 0 {
                let scale_f = scale as f32;
                let lw = (f64::from(size.width) / scale) as f32;
                let lh = (f64::from(size.height) / scale) as f32;
                floating.layer.resize(lw, lh, scale_f);
                gpu.resize_surface(&mut floating.surface, size.width, size.height);
                floating.logical_size = (lw, lh);
                floating.scale = scale_f;
            }
        }
        #[cfg(target_os = "windows")]
        if let Some(floating) = self.floating_overlay.as_mut() {
            if size.width > 0 && size.height > 0 {
                let _ = floating.window.request_inner_size(size);
                gpu.resize_surface(&mut floating.surface, size.width, size.height);
                floating.size = size;
                floating.scale = scale;
            }
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let _ = (size, scale, gpu);
    }

    fn hide_floating_layer(&mut self) {
        #[cfg(target_os = "macos")]
        if let Some(floating) = self.floating.as_mut() {
            if floating.visible {
                floating.layer.set_visible(false);
                floating.visible = false;
            }
            floating.layer.set_hit_regions(&[]);
            floating.layer.set_backdrop_regions(
                &[],
                imagine_platform::FloatingBackdrop::None,
                false,
            );
        }
        #[cfg(target_os = "windows")]
        if let Some(floating) = self.floating_overlay.as_mut() {
            if floating.visible {
                floating.window.set_visible(false);
                floating.visible = false;
            }
            imagine_platform::bind_owner_floating_overlay(&self.window, None);
            if !floating.regions.is_empty() {
                imagine_platform::set_floating_overlay_hit_regions(
                    &floating.window,
                    &[],
                    floating.scale as f32,
                );
                floating.regions.clear();
            }
        }
    }

    fn destroy_floating(&mut self) {
        #[cfg(target_os = "macos")]
        {
            self.floating = None;
        }
        #[cfg(target_os = "windows")]
        if let Some(floating) = self.floating_overlay.take() {
            imagine_platform::bind_owner_floating_overlay(&self.window, None);
            detach_overlay_window(&self.window, &floating.window);
        }
    }

    fn sync_compact_after_layout_change(&mut self) {
        let now = Instant::now();
        if self.browser.settings.layout == LayoutMode::Compact && !self.floating_failed {
            self.ui.compact_force_classic = false;
        }
        let compact_active = self.is_compact_mode();
        let reveal_mode = self.tabs_reveal_mode();
        self.resize_edge_hover &= reveal_mode && !compact_active;
        let pinned = self.tabs_reveal_pinned();
        let overlay_open = self.tabs_reveal_overlay_open();
        let reduce_motion = prefers_reduced_motion();
        self.compact.on_layout_changed(
            &mut self.ui,
            reveal_mode,
            pinned,
            overlay_open,
            now,
            reduce_motion,
        );
        let active = self.browser.active_tab_meta().map(|t| (t.id, t.engine));
        self.compact.sync_active_tab(
            &mut self.ui,
            active,
            compact_active,
            pinned,
            overlay_open,
            now,
            reduce_motion,
        );
        if !compact_active {
            self.hide_floating_layer();
            // Classique masqué : les feux suivent la rangée d'onglets au prochain rendu,
            // sans réapparaître un instant au-dessus de la barre d'outils.
            if !self.is_classic_autohide_mode() {
                self.sync_window_buttons(false, true);
            }
        }
    }

    fn sync_video_presence(&mut self) {
        self.video_tabs.retain(|&id| {
            self.browser.tab(id).is_some_and(|t| {
                t.engine == EngineKind::WebView && t.lifecycle != Lifecycle::Hibernated
            })
        });
        self.ui.active_tab_has_video = self
            .browser
            .active_tab
            .is_some_and(|id| self.video_tabs.contains(&id));
    }

    fn resize_inset(&self) -> f32 {
        if cfg!(target_os = "windows")
            && !self.window.is_maximized()
            && !self.ui.content_fullscreen
            && self.window.fullscreen().is_none()
        {
            imagine_platform::WINDOWS_RESIZE_BORDER as f32
        } else {
            0.0
        }
    }

    fn frame_interval(&self) -> Duration {
        frame_interval_from_millihertz(
            self.window
                .current_monitor()
                .and_then(|monitor| monitor.refresh_rate_millihertz()),
        )
    }

    fn bookmark_animation_active(&self) -> bool {
        self.ui.bookmark_drag.is_some() || !self.ui.bookmark_anim_offsets.is_empty()
    }

    fn tick_bookmark_animation(&mut self) -> bool {
        if !self.bookmark_animation_active() {
            self.bookmark_anim_tick = None;
            self.ui.bookmark_anim_surface = None;
            return false;
        }
        let interval = self.frame_interval();
        self.dirty |= self.advance_bookmark_animation(interval);
        self.bookmark_animation_active()
    }

    fn advance_bookmark_animation(&mut self, interval: Duration) -> bool {
        let now = Instant::now();
        let last = self.bookmark_anim_tick.get_or_insert(now);
        let elapsed = now - *last;
        if elapsed.is_zero() || elapsed < interval {
            return false;
        }
        *last = now;
        drag::advance_bookmark_offsets(
            &mut self.ui.bookmark_anim_offsets,
            &self.bookmark_anim_targets,
            elapsed.as_secs_f32(),
        );
        true
    }

    fn cancel_bookmark_drag(&mut self) {
        if self.ui.bookmark_drag.take().is_some() {
            self.bookmark_anim_targets.clear();
            self.dirty = true;
            self.window.request_redraw();
        }
    }

    fn resolved_theme(&self) -> imagine_core::ResolvedTheme {
        use imagine_core::{ResolvedTheme, ThemeMode};
        // Thème imposé par une extension active, sans toucher aux préférences enregistrées.
        let extension_theme = if self.is_private {
            None
        } else {
            crate::extensions::theme_override(&self.ui.extensions)
        };
        match extension_theme.unwrap_or(self.browser.settings.theme) {
            ThemeMode::Light => ResolvedTheme::Light,
            ThemeMode::Dark => ResolvedTheme::Dark,
            ThemeMode::System => self
                .window
                .theme()
                .map_or_else(detect_system_theme, |t| theme_from_winit(Some(t))),
        }
    }

    /// Aligne l'interface de la fenêtre sur la liste publiée (vide et figée en privé).
    fn sync_extensions(&mut self, registry: &ExtensionRegistry) {
        let theme = self.resolved_theme();
        crate::extensions::sync_window(&mut self.ui, self.is_private, registry);
        if self.ui.webextension_pending.is_none() {
            self.pending_webextension = None;
        }
        if self.resolved_theme() != theme {
            self.apply_chrome_translucency();
        }
        self.dirty = true;
    }

    /// Fixe le mode privé avant tout rendu, avec l'état d'extensions correspondant.
    fn set_private(&mut self, private: bool, registry: &ExtensionRegistry) {
        self.is_private = private;
        self.sync_extensions(registry);
    }

    fn set_window_fullscreen(&mut self, active: bool) {
        // Une vidéo dans une fenêtre déjà en plein écran doit laisser intact
        // le placement mémorisé par winit jusqu'à la sortie du plein écran fenêtre.
        if self.window.fullscreen().is_some() == active {
            return;
        }
        #[cfg(target_os = "windows")]
        if active {
            // Tant que la fenêtre est maximisée, WM_NCCALCSIZE de winit
            // limite la zone cliente à rcWork, qui exclut la barre des tâches.
            self.maximize_on_fullscreen_exit = self.window.is_maximized();
            if self.maximize_on_fullscreen_exit {
                self.window.set_maximized(false);
            }
            imagine_platform::set_fullscreen_frame(&self.window, true);
            self.chrome_backdrop_supported = false;
        }
        self.window
            .set_fullscreen(active.then_some(winit::window::Fullscreen::Borderless(None)));
        #[cfg(target_os = "windows")]
        if !active {
            imagine_platform::set_fullscreen_frame(&self.window, false);
            if std::mem::take(&mut self.maximize_on_fullscreen_exit) {
                self.window.set_maximized(true);
            }
            self.apply_chrome_translucency();
        }
    }

    fn apply_chrome_translucency(&mut self) {
        // Un changement de thème ne doit pas rétablir les marges DWM sur la vidéo.
        #[cfg(target_os = "windows")]
        if self.ui.content_fullscreen || self.window.fullscreen().is_some() {
            return;
        }
        self.chrome_backdrop_supported = imagine_platform::set_window_translucent(
            &self.window,
            self.ui.onboarding.is_none() && self.browser.settings.chrome_translucent,
            self.resolved_theme() == imagine_core::ResolvedTheme::Dark,
        );
    }

    fn wants_overlay(&self) -> bool {
        self.ui.omnibox_open
            || self.ui.menu_open
            || self.ui.context_menu.is_some()
            || self.ui.bookmark_popover.is_some()
            || self.ui.open_bookmark_folder.is_some()
            || self.ui.password_picker_open
            || self.ui.split_popover_open
            || self.ui.split_pane_menu.is_some()
            || self.ui.pending_confirmation.is_some()
    }

    fn split_transition(&self, spawn: Option<Rect>) -> SplitTransition {
        SplitTransition {
            from: self.last_frame.as_ref().map_or_else(Vec::new, |frame| {
                let single = self
                    .frame_tab
                    .and_then(|id| self.ui.split_animated_panes.get(&id).copied());
                split_frame_rects(frame, self.frame_tab, single)
            }),
            spawn,
        }
    }

    fn pane_readers(&self) -> PaneReaders<'_> {
        let mut readers = PaneReaders {
            docs: Vec::new(),
            scrolls: Vec::new(),
        };
        if let Some(group) = self.browser.active_split_group() {
            for id in &group.panes {
                if let Some(doc) = self.reader_docs.get(id) {
                    readers.docs.push((*id, doc));
                }
                if let Some(&scroll) = self.reader_scrolls.get(id) {
                    readers.scrolls.push((*id, scroll));
                }
            }
        }
        readers
    }

    fn clear_split_drop(&mut self) {
        self.dirty |= self.ui.split_drop_edge.take().is_some();
        self.ui.split_drop_label = None;
        self.ui.split_drop_cursor = None;
    }

    fn sync_update_status(&mut self, status: &UpdateStatus) {
        if self.ui.update_status != *status {
            self.ui.update_status.clone_from(status);
            self.last_frame = None;
            self.dirty = true;
            self.window.request_redraw();
        }
    }

    fn close_popups(&mut self) {
        if self.wants_overlay() {
            self.ui.close_omnibox();
            self.ui.close_all_menus();
            self.ui.hovered_action = None;
            self.dirty = true;
        }
    }

    fn destroy_overlay(&mut self) {
        if let Some(o) = self.overlay.take() {
            detach_overlay_window(&self.window, &o.window);
            self.last_overlay_pos = None;
            self.overlay_opaque = false;
        }
    }
}

/// Bascule le mode Éco explicite ; renvoie `true` s'il vient d'être activé. Le retour au
/// standard restaure les seuils depuis `MemoryPolicy::default()`.
fn toggle_eco_policy(policy: &mut imagine_core::MemoryPolicy) -> bool {
    let enable = policy.max_live_webviews > 1;
    policy.throttle_after_ms = 0;
    if enable {
        policy.max_live_webviews = 1;
        policy.min_protect_after_active_ms = 5_000;
        policy.hibernate_after_ms = 60_000;
    } else {
        let standard = imagine_core::MemoryPolicy::default();
        policy.max_live_webviews = standard.max_live_webviews;
        policy.min_protect_after_active_ms = standard.min_protect_after_active_ms;
        policy.hibernate_after_ms = standard.hibernate_after_ms;
    }
    enable
}

/// Bande haute de redimensionnement (`0 <= y < inset`) en pixels logiques ; fenêtre déjà filtrée.
fn on_top_resize_edge((x, y): (f32, f32), inset: f32) -> bool {
    inset > 0.0 && x >= 0.0 && (0.0..inset).contains(&y)
}

#[cfg(test)]
mod tests {
    use super::*;
    use imagine_core::{
        AccentColor, FontSizeSetting, LayoutMode, SafeBrowsingMode, SearchEngineId, ThemeMode,
    };

    #[test]
    fn favicon_textures_follow_tab_identity_across_sleep_copy_transfer_and_close() {
        let mut source = BrowserState::new_empty_with_id_base(1);
        let mut target = BrowserState::new_empty_with_id_base(100);
        let tab = source.open_url_in_new_tab("https://site.test/", 0);
        source.tabs[0].favicon = Some(Arc::from(vec![1; 4096]));
        let copy = source.duplicate_tab(tab, 1).unwrap();
        let mut owners = HashMap::from([(tab, 1), (copy, 1)]);
        let mut uploaded = HashMap::new();
        let mut writes = Vec::new();

        let mut sync = |b: &BrowserState, id, uploaded: &mut HashMap<TabId, Arc<[u8]>>| {
            sync_favicon_texture(
                uploaded,
                id,
                b.tab(id).unwrap().favicon.as_ref(),
                |pixels| {
                    writes.push((id, pixels.map(|bytes| bytes[0])));
                    true
                },
            )
        };
        assert!(sync(&source, tab, &mut uploaded));
        assert!(source.mark_tab_hibernated(tab));
        assert!(!sync(&source, tab, &mut uploaded));
        assert!(sync(&source, copy, &mut uploaded));
        assert!(Arc::ptr_eq(&uploaded[&tab], &uploaded[&copy]));

        target.adopt_tab(source.detach_tab(tab, 2).unwrap(), None, true, 2);
        owners.insert(tab, 2);
        let mut removed = Vec::new();
        prune_favicon_textures(&mut uploaded, &owners, |id| removed.push(id));
        assert!(removed.is_empty());
        assert!(!sync(&target, tab, &mut uploaded));

        source.tabs[0].favicon = Some(Arc::from(vec![2; 4096]));
        assert!(sync(&source, copy, &mut uploaded));
        assert!(!sync(&source, copy, &mut uploaded));
        target.navigate_active("https://other.test/", 3).unwrap();
        assert!(sync(&target, tab, &mut uploaded));
        assert!(!sync(&target, tab, &mut uploaded));
        assert_eq!(
            writes,
            [
                (tab, Some(1)),
                (copy, Some(1)),
                (copy, Some(2)),
                (tab, None)
            ]
        );

        // La fermeture de la fenêtre source retire les propriétaires de tous ses onglets.
        owners.retain(|_, key| *key != 1);
        prune_favicon_textures(&mut uploaded, &owners, |id| removed.push(id));
        assert_eq!(removed, [copy]);
        assert!(uploaded.is_empty());
    }

    #[test]
    fn classic_top_resize_edge_filter_rejects_outside_and_client() {
        assert!(on_top_resize_edge((100.0, 2.0), 6.0));
        assert!(on_top_resize_edge((0.0, 0.0), 6.0));
        assert!(!on_top_resize_edge((100.0, 8.0), 6.0));
        assert!(!on_top_resize_edge((100.0, -0.5), 6.0));
        assert!(!on_top_resize_edge((-1.0, 2.0), 6.0));
        assert!(!on_top_resize_edge((100.0, 2.0), 0.0));
    }

    #[test]
    fn classic_autohide_reveals_at_top_edge_holds_while_used_and_hides_after_leaving() {
        let mut browser = BrowserState::new_empty_with_id_base(1);
        browser.settings.layout = LayoutMode::Horizontal;
        assert!(browser.settings.classic_tabs_autohide);
        browser.open_url_in_new_tab("https://one.example", 0);
        let other = browser.open_url_in_new_tab("https://two.example", 1);
        assert_eq!(browser.tab(other).unwrap().engine, EngineKind::WebView);
        let frame = |ui: &UiState| {
            build_frame(&RenderInput {
                browser: &browser,
                ui,
                theme: imagine_core::ResolvedTheme::Light,
                chrome_translucent_effective: true,
                platform: PlatformChrome::current(),
                memory: MemorySnapshot {
                    app_bytes: 0,
                    web_subprocesses_bytes: 0,
                    total_bytes: 0,
                    subprocess_count: 0,
                    pressure: imagine_core::MemoryPressure::Normal,
                    metric_name: "test",
                },
                reader_doc: None,
                pane_reader_docs: &[],
                pane_reader_scrolls: &[],
                width: 1280.0,
                height: 800.0,
                resize_inset: 0.0,
                inline_overlay: false,
                overlay_opaque: false,
                floating_separate_layer: true,
                native_glass_active: false,
                data: imagine_ui::PageData::default(),
            })
        };
        // Même entrée qu'`update_compact_pointer` en Classique masqué : actif, jamais épinglé.
        fn point(frame: &FrameOutput, (x, y): (f32, f32), now: Instant) -> CompactPointerInput<'_> {
            assert!(frame.classic_tabs_autohide && !frame.compact_active);
            CompactPointerInput {
                x,
                y,
                now,
                in_bounds: true,
                compact_active: true,
                classic_tabs_autohide: frame.classic_tabs_autohide,
                pinned: false,
                overlay_open: false,
                hover_keep_rects: &frame.compact_hover_keep_rects,
                pill_rect: frame.compact_pill_rect,
                reduce_motion: true,
            }
        }
        let tick = |controller: &mut CompactController, ui: &mut UiState, keeps: &[Rect], at| {
            controller.tick(ui, true, false, false, keeps, at, true)
        };

        let now = Instant::now();
        let mut controller = CompactController::new(now);
        let mut ui = UiState::default();
        // Inactivité et pastille réservées au Compact : jamais armées en Classique.
        controller.sync_active_tab(
            &mut ui,
            Some((other, EngineKind::WebView)),
            false,
            false,
            false,
            now,
            true,
        );
        let hidden = frame(&ui);
        assert!(!hidden.compact_tabs_visible && hidden.tab_rects.is_empty());

        // Survol de la barre d'outils hors bande haute : rien.
        controller.on_pointer(&mut ui, point(&hidden, (640.0, 20.0), now));
        assert!(!ui.compact_tabs_revealed);
        // Une traversée de la bande haute ne révèle rien, même après l'échéance initiale.
        controller.on_pointer(&mut ui, point(&hidden, (640.0, 0.0), now));
        assert!(!ui.compact_tabs_revealed);
        assert!(controller.needs_cursor_tracking(&ui, false));
        let crossed = now + Duration::from_millis(40);
        controller.on_pointer(&mut ui, point(&hidden, (640.0, 20.0), crossed));
        let entered = now + Duration::from_millis(120);
        let cancelled = tick(&mut controller, &mut ui, &[], entered);
        assert_eq!(cancelled.next_deadline, None);
        assert!(!ui.compact_tabs_revealed);
        assert!(!controller.needs_cursor_tracking(&ui, false));

        // La saisie garde le chrome masqué même lors d'un survol prolongé du bord haut.
        ui.open_omnibox("https://two.example");
        let mut editing = point(&hidden, (640.0, 0.0), entered);
        editing.in_bounds =
            !WinState::classic_omnibox_blocks_tab_reveal(&ui, editing.classic_tabs_autohide);
        editing.overlay_open = true;
        controller.on_pointer(&mut ui, editing);
        let entered = entered + Duration::from_millis(120);
        let during_edit = controller.tick(&mut ui, true, false, true, &[], entered, true);
        assert_eq!(during_edit.next_deadline, None);
        assert_eq!(frame(&ui).content_rect, hidden.content_rect);
        assert!(!ui.compact_tabs_revealed);
        ui.close_omnibox();

        // Contrat Classique : entrée jusqu'à y=10, maintien du délai jusqu'à y=14, délai de 70 ms.
        let ms = Duration::from_millis;
        // Un y=13 seul (hors zone d'entrée) n'arme rien, même longtemps après.
        controller.on_pointer(&mut ui, point(&hidden, (640.0, 13.0), entered));
        let lone = tick(&mut controller, &mut ui, &[], entered + ms(200));
        assert_eq!(lone.next_deadline, None, "y=13 seul ne doit rien armer");
        assert!(!ui.compact_tabs_revealed);

        // Arrivée à y=10 puis tremblement à y=13/y=14 : l'échéance initiale (70 ms) est conservée.
        let t0 = entered + ms(210);
        controller.on_pointer(&mut ui, point(&hidden, (640.0, 10.0), t0));
        let armed = tick(&mut controller, &mut ui, &[], t0 + ms(1));
        assert_eq!(
            armed.next_deadline,
            Some(t0 + ms(70)),
            "y=10 doit armer le délai de 70 ms"
        );
        controller.on_pointer(&mut ui, point(&hidden, (640.0, 13.0), t0 + ms(40)));
        controller.on_pointer(&mut ui, point(&hidden, (640.0, 14.0), t0 + ms(55)));
        let jitter = tick(&mut controller, &mut ui, &[], t0 + ms(69));
        assert_eq!(
            jitter.next_deadline,
            Some(t0 + ms(70)),
            "le tremblement ne réarme pas le délai"
        );
        assert!(!ui.compact_tabs_revealed, "encore masqué à +69 ms");
        tick(&mut controller, &mut ui, &[], t0 + ms(70));
        assert!(ui.compact_tabs_revealed, "révélé à 70 ms depuis y=10");
        // Retour à la page : masquage après 350 ms comme avant.
        let t1 = t0 + ms(70);
        controller.on_pointer(&mut ui, point(&hidden, (640.0, 500.0), t1));
        tick(&mut controller, &mut ui, &[], t1 + ms(349));
        assert!(ui.compact_tabs_revealed);
        tick(&mut controller, &mut ui, &[], t1 + ms(350));
        assert!(!ui.compact_tabs_revealed);

        // Hors zone (y=20) après armement : annulation, aucune révélation à l'échéance.
        let t2 = t1 + ms(400);
        controller.on_pointer(&mut ui, point(&hidden, (640.0, 10.0), t2));
        controller.on_pointer(&mut ui, point(&hidden, (640.0, 20.0), t2 + ms(30)));
        let off = tick(&mut controller, &mut ui, &[], t2 + ms(70));
        assert_eq!(off.next_deadline, None);
        assert!(!ui.compact_tabs_revealed);

        // Un survol immobile au bord (y=10) révèle les onglets et décale la page à 70 ms.
        let entered = t2 + ms(200);
        controller.on_pointer(&mut ui, point(&hidden, (640.0, 10.0), entered));
        let before = tick(&mut controller, &mut ui, &[], entered + ms(69));
        let now = entered + ms(70);
        assert_eq!(before.next_deadline, Some(now));
        assert!(!ui.compact_tabs_revealed);
        let due = tick(&mut controller, &mut ui, &[], now);
        assert!(due.dirty);
        assert_eq!(due.next_deadline, None);
        let shown = frame(&ui);
        assert!(shown.compact_tabs_visible);
        assert_eq!(
            shown.content_rect.y,
            hidden.content_rect.y + imagine_ui::layout::TAB_BAR_H
        );
        assert_eq!(
            shown.content_rect.height,
            hidden.content_rect.height - imagine_ui::layout::TAB_BAR_H
        );
        let (_, tab) = shown.tab_rects[0];
        let keeps = shown.compact_hover_keep_rects.clone();

        // Survol d'un onglet : la rangée reste, même bien après le délai.
        let on_tab = (tab.x + tab.width / 2.0, tab.y + tab.height / 2.0);
        controller.on_pointer(&mut ui, point(&shown, on_tab, now));
        let later = now + Duration::from_secs(5);
        tick(&mut controller, &mut ui, &keeps, later);
        assert!(ui.compact_tabs_revealed && frame(&ui).compact_tabs_visible);
        assert!(!ui.compact_reading && !ui.compact_pill_expanded);

        // Survol de la barre descendue : la cible d'adresse reste à portée après le délai.
        let address = shown
            .hit_boxes
            .iter()
            .find(|h| h.action == UiAction::OpenOmnibox)
            .unwrap()
            .rect;
        let on_address = (
            address.x + address.width / 2.0,
            address.y + address.height / 2.0,
        );
        controller.on_pointer(&mut ui, point(&shown, on_address, later));
        let later = later + Duration::from_millis(350);
        tick(&mut controller, &mut ui, &keeps, later);
        let held = frame(&ui);
        assert_eq!(held.content_rect, shown.content_rect);
        assert_eq!(
            held.hit_test_main(on_address.0, on_address.1),
            Some(UiAction::OpenOmnibox)
        );

        // Le pointeur peut parcourir les suggestions de l'omnibox en gardant la géométrie.
        ui.open_omnibox("https://two.example");
        assert!(!WinState::classic_omnibox_blocks_tab_reveal(&ui, true));
        let mut editing = point(&shown, (640.0, 160.0), later);
        editing.overlay_open = true;
        controller.on_pointer(&mut ui, editing);
        let later = later + Duration::from_millis(350);
        controller.tick(&mut ui, true, false, true, &keeps, later, true);
        assert_eq!(frame(&ui).content_rect, shown.content_rect);
        assert!(ui.compact_tabs_revealed);
        ui.close_omnibox();

        // Glisser-déposer d'un onglet : la rangée reste même curseur sur la page.
        ui.dragging_tab = Some(other);
        controller.on_pointer(&mut ui, point(&shown, (640.0, 500.0), later));
        tick(
            &mut controller,
            &mut ui,
            &keeps,
            later + Duration::from_secs(2),
        );
        assert!(ui.compact_tabs_revealed);
        ui.dragging_tab = None;

        // Sortie vers la page : le contenu reprend sa place après le délai de masquage.
        let leave = later + Duration::from_secs(3);
        controller.on_pointer(&mut ui, point(&shown, (640.0, 500.0), leave));
        for (elapsed, visible) in [(349, true), (350, false)] {
            tick(
                &mut controller,
                &mut ui,
                &keeps,
                leave + Duration::from_millis(elapsed),
            );
            let f = frame(&ui);
            assert_eq!(f.compact_tabs_visible, visible, "{elapsed} ms");
            assert_eq!(
                f.content_rect,
                if visible {
                    shown.content_rect
                } else {
                    hidden.content_rect
                }
            );
        }
        assert!(!ui.compact_reading);

        let now = leave + Duration::from_millis(400);
        controller.on_pointer(&mut ui, point(&hidden, (640.0, 0.0), now));
        let mut outside = point(&hidden, (640.0, 0.0), now + Duration::from_millis(40));
        outside.in_bounds = false;
        controller.on_pointer(&mut ui, outside);
        let now = now + Duration::from_millis(120);
        assert_eq!(tick(&mut controller, &mut ui, &[], now).next_deadline, None);
        assert!(!ui.compact_tabs_revealed);

        // Un glissement en cours révèle la rangée sans attendre le délai de survol.
        controller.on_pointer(&mut ui, point(&hidden, (640.0, 0.0), now));
        ui.dragging_tab = Some(other);
        let drag = tick(
            &mut controller,
            &mut ui,
            &[],
            now + Duration::from_millis(1),
        );
        assert_eq!(drag.next_deadline, None);
        assert!(ui.compact_tabs_revealed && frame(&ui).compact_tabs_visible);
    }

    #[test]
    fn compact_split_tabs_hide_after_leaving_the_floating_controls() {
        fn point(frame: &FrameOutput, (x, y): (f32, f32), now: Instant) -> CompactPointerInput<'_> {
            CompactPointerInput {
                x,
                y,
                now,
                in_bounds: true,
                compact_active: frame.compact_active,
                classic_tabs_autohide: frame.classic_tabs_autohide,
                pinned: false,
                overlay_open: false,
                hover_keep_rects: &frame.compact_hover_keep_rects,
                pill_rect: frame.compact_pill_rect,
                reduce_motion: true,
            }
        }

        let mut browser = BrowserState::new_empty_with_id_base(1);
        browser.settings.layout = LayoutMode::Compact;
        browser.settings.compact_tabs_pinned = false;
        browser.open_url_in_new_tab("https://web.example", 0);
        browser.set_active_split_layout(SplitLayout::TwoColumns, 1);
        let picker = browser.active_tab.unwrap();
        assert_eq!(browser.tab(picker).unwrap().engine, EngineKind::Native);

        let frame = |ui: &UiState| {
            build_frame(&RenderInput {
                browser: &browser,
                ui,
                theme: imagine_core::ResolvedTheme::Light,
                chrome_translucent_effective: true,
                platform: PlatformChrome::current(),
                memory: MemorySnapshot {
                    app_bytes: 0,
                    web_subprocesses_bytes: 0,
                    total_bytes: 0,
                    subprocess_count: 0,
                    pressure: imagine_core::MemoryPressure::Normal,
                    metric_name: "test",
                },
                reader_doc: None,
                pane_reader_docs: &[],
                pane_reader_scrolls: &[],
                width: 1280.0,
                height: 800.0,
                resize_inset: 0.0,
                inline_overlay: false,
                overlay_opaque: false,
                floating_separate_layer: true,
                native_glass_active: false,
                data: imagine_ui::PageData::default(),
            })
        };
        let now = Instant::now();
        let mut controller = CompactController::new(now);
        let mut ui = UiState::default();
        let hidden = frame(&ui);
        assert!(hidden.split_active && hidden.compact_active && !hidden.compact_tabs_visible);
        controller.on_pointer(
            &mut ui,
            point(
                &hidden,
                (640.0, imagine_ui::COMPACT_TOP_EDGE_TRIGGER_H),
                now,
            ),
        );
        let revealed = frame(&ui);
        assert!(revealed.compact_tabs_visible);
        let (_, pill) = revealed
            .pane_url_rects
            .iter()
            .find(|(id, _)| *id == picker)
            .unwrap();
        controller.on_pointer(
            &mut ui,
            point(
                &revealed,
                (pill.x + pill.width / 2.0, pill.y + pill.height / 2.0),
                now,
            ),
        );
        let keeps = &revealed.compact_hover_keep_rects;
        let leave = now + Duration::from_millis(500);
        controller.tick(
            &mut ui,
            revealed.compact_active,
            false,
            false,
            keeps,
            leave,
            true,
        );
        assert!(frame(&ui).compact_tabs_visible);

        controller.on_pointer(&mut ui, point(&revealed, (640.0, 400.0), leave));
        for (elapsed, visible) in [(349, true), (350, false)] {
            controller.tick(
                &mut ui,
                revealed.compact_active,
                false,
                false,
                keeps,
                leave + Duration::from_millis(elapsed),
                true,
            );
            assert_eq!(frame(&ui).compact_tabs_visible, visible);
        }
    }

    #[test]
    fn split_selection_includes_the_active_tab_and_caps_at_four() {
        let mut selected = Vec::new();
        for id in 2..=5 {
            toggle_split_selection(&mut selected, Some(TabId(1)), TabId(id));
        }
        assert_eq!(selected, [TabId(1), TabId(2), TabId(3), TabId(4)]);
        toggle_split_selection(&mut selected, Some(TabId(1)), TabId(3));
        toggle_split_selection(&mut selected, Some(TabId(1)), TabId(5));
        assert_eq!(selected, [TabId(1), TabId(2), TabId(4), TabId(5)]);
    }

    #[test]
    fn wheel_targets_the_reader_under_the_pointer_even_when_inactive() {
        let mut browser = BrowserState::new_empty_with_id_base(1);
        let reader = browser.open_url_in_new_tab("https://reader.example", 0);
        browser.switch_active_engine(EngineKind::Reader);
        let web = browser.open_url_in_new_tab("https://web.example", 0);
        browser.split_tabs_together(&[reader, web], None, 1);
        let bounds = Rect {
            x: 0.0,
            y: 0.0,
            width: 400.0,
            height: 600.0,
        };
        let panes = [(reader, bounds), (web, Rect { x: 410.0, ..bounds })];
        assert_eq!(browser.active_tab, Some(web));
        assert_eq!(
            split_reader_at(&browser, &panes, (180.0, 60.0)),
            Some(reader)
        );
        assert_eq!(split_reader_at(&browser, &panes, (405.0, 60.0)), None);
        assert_eq!(split_reader_at(&browser, &panes, (420.0, 60.0)), None);
    }

    #[test]
    fn title_bar_double_click_requires_two_quick_nearby_presses() {
        let first = TitleBarClick {
            time: Instant::now(),
            position: (40.0, 20.0),
        };
        let second = |ms, position| TitleBarClick {
            time: first.time + Duration::from_millis(ms),
            position,
        };
        assert!(second(399, (43.0, 24.0)).follows(first));
        assert!(!second(400, first.position).follows(first));
        assert!(!second(100, (46.0, 20.0)).follows(first));
        assert!(!second(100, (45.0, 25.0)).follows(first));
    }

    #[test]
    fn pip_shortcut_is_ignored_while_editing_or_on_repeat() {
        assert!(!allow_native_shortcut(&ShortcutCmd::TogglePip, true, false));
        assert!(!allow_native_shortcut(&ShortcutCmd::TogglePip, false, true));
        assert!(allow_native_shortcut(&ShortcutCmd::TogglePip, false, false));
        assert!(allow_native_shortcut(&ShortcutCmd::OpenOmnibox, true, true));
    }

    #[test]
    fn pip_cursor_delta_uses_logical_points_and_falls_back_to_ipc() {
        let start = Some((-24.0, 52.0));
        let current = Some((51.0, 22.0));
        let fallback = (8.5, 9.5);
        assert_eq!(
            pip_cursor_delta(start, current, PlatformChrome::MacOs, 2.0, fallback),
            (75.0, -30.0)
        );
        assert_eq!(
            pip_cursor_delta(start, current, PlatformChrome::Windows, 1.5, fallback),
            (50.0, -20.0)
        );
        assert_eq!(
            pip_cursor_delta(start, None, PlatformChrome::Windows, 1.5, fallback),
            fallback
        );
        assert_eq!(
            pip_cursor_delta(None, current, PlatformChrome::MacOs, 2.0, fallback),
            fallback
        );
    }

    #[test]
    fn pip_aspect_updates_only_the_source_and_refits_custom_geometry() {
        let mut browser = BrowserState::new_with_defaults(0);
        let source = browser.open_url_in_new_tab("https://example.com/video", 1);
        let other = browser.open_new_tab(2);
        let mut ui = UiState {
            pip_tab: Some(source),
            ..UiState::default()
        };
        let content = Rect {
            x: 0.0,
            y: 100.0,
            width: 1280.0,
            height: 720.0,
        };
        let custom = Rect {
            x: 500.0,
            y: 350.0,
            width: 384.0,
            height: 216.0,
        };
        ui.pip_custom_rect = Some(custom);

        assert!(!update_pip_aspect(
            &mut ui,
            other,
            2560,
            1080,
            Some(content)
        ));
        assert_eq!(ui.pip_aspect, imagine_ui::DEFAULT_PIP_ASPECT);
        assert_eq!(ui.pip_custom_rect, Some(custom));

        assert!(update_pip_aspect(
            &mut ui,
            source,
            2560,
            1080,
            Some(content)
        ));
        assert_eq!(ui.pip_aspect, 2560.0 / 1080.0);
        let rect = ui.pip_custom_rect.unwrap();
        assert_eq!((rect.x, rect.y), (custom.x, custom.y));
        assert!((rect.width / rect.height - ui.pip_aspect).abs() < 0.001);
        assert_eq!(
            pip_target(&browser, &ui, content, None),
            Some((source, rect))
        );
        assert!(!update_pip_aspect(
            &mut ui,
            source,
            5120,
            2160,
            Some(content)
        ));

        ui.pip_custom_rect = None;
        assert!(update_pip_aspect(&mut ui, source, 1080, 1920, None));
        let (_, rect) = pip_target(&browser, &ui, content, None).unwrap();
        assert!((rect.width / rect.height - 9.0 / 16.0).abs() < 0.001);
    }

    #[test]
    fn tab_drag_uses_a_transparent_overlay_window_without_a_split_edge() {
        let mut ui = UiState {
            dragging_tab: Some(TabId(1)),
            split_drop_cursor: Some((500.0, 300.0)),
            ..UiState::default()
        };
        for visible_has_webview in [false, true] {
            let uses_tab_drag_window = |wants_overlay: bool, overlay_opaque: bool| {
                let tab_drag_overlay = tab_drag_overlay_active(!wants_overlay, &ui);
                let split_drop_window = tab_drag_overlay && !overlay_opaque;
                use_overlay_window(
                    split_drop_window,
                    visible_has_webview,
                    split_drop_window,
                    false,
                )
            };
            assert!(uses_tab_drag_window(false, false));
            assert!(!uses_tab_drag_window(false, true));
            assert!(!uses_tab_drag_window(true, false));
        }
        ui.split_drop_cursor = None;
        assert!(!tab_drag_overlay_active(true, &ui));
        ui.dragging_tab = None;
        ui.split_drop_edge = Some(SplitEdge::Left);
        assert!(tab_drag_overlay_active(true, &ui));
    }

    #[test]
    fn floating_pip_uses_an_overlay_window_even_above_native_content() {
        let mut browser = BrowserState::new_with_defaults(0);
        let source = browser.open_url_in_new_tab("https://example.com/video", 1);
        let mut ui = UiState {
            pip_tab: Some(source),
            ..UiState::default()
        };
        let content = Rect {
            x: 0.0,
            y: 100.0,
            width: 1000.0,
            height: 650.0,
        };
        assert!(pip_target(&browser, &ui, content, None).is_none());

        browser.open_new_tab(2);
        assert_eq!(
            browser.active_tab_meta().unwrap().engine,
            EngineKind::Native
        );
        let target = pip_target(&browser, &ui, content, None);
        assert_eq!(target.map(|(tab, _)| tab), Some(source));
        assert!(use_overlay_window(true, false, target.is_some(), false));
        assert!(!use_overlay_window(true, false, target.is_some(), true));
        assert!(!use_overlay_window(false, false, target.is_some(), false));
        let active = browser.active_tab.unwrap();
        browser.split_tabs_together(&[active, source], None, 2);
        assert!(pip_target(&browser, &ui, content, None).is_none());
        browser.set_active_split_layout(SplitLayout::Single, 2);
        let moved = Rect {
            x: 8.0,
            y: 120.0,
            width: 160.0,
            height: 90.0,
        };
        ui.pip_custom_rect = Some(moved);
        assert_eq!(
            pip_target(&browser, &ui, content, None),
            Some((source, moved))
        );
        ui.content_fullscreen = true;
        assert!(pip_target(&browser, &ui, content, None).is_none());

        ui.content_fullscreen = false;
        browser.close_tab(source, 3);
        assert!(pip_target(&browser, &ui, content, None).is_none());
    }

    #[test]
    fn detached_pip_suppresses_inline_target_while_preserving_state_and_routes_toggle_detach() {
        let mut browser = BrowserState::new_with_defaults(0);
        let source = browser.open_url_in_new_tab("https://example.com/video", 1);
        let other = browser.open_url_in_new_tab("https://example.com/docs", 2);
        let mut ui = UiState {
            pip_tab: Some(source),
            ..UiState::default()
        };
        browser
            .tabs
            .iter_mut()
            .find(|t| t.id == source)
            .unwrap()
            .protection
            .pip = true;
        let content = Rect {
            x: 0.0,
            y: 100.0,
            width: 1280.0,
            height: 720.0,
        };

        // En mode intégré, pip_target est actif.
        assert!(pip_target(&browser, &ui, content, None).is_some());
        // Quand un autre onglet serait détaché, le PiP intégré de `source` reste actif.
        assert!(pip_target(&browser, &ui, content, Some(other)).is_some());
        // Quand `source` est détaché, pip_target retourne None tout en préservant l'état PiP.
        assert!(pip_target(&browser, &ui, content, Some(source)).is_none());
        assert_eq!(ui.pip_tab, Some(source));
        assert!(browser.tab(source).unwrap().protection.pip);

        // Routage de PipAction::ToggleDetach vers WindowCommand::TogglePipDetach.
        assert_eq!(
            pip_action_command(ui.pip_tab, source, PipAction::ToggleDetach),
            Some(WindowCommand::TogglePipDetach(source))
        );
        assert_eq!(
            pip_action_command(ui.pip_tab, other, PipAction::ToggleDetach),
            None
        );
        assert_eq!(
            pip_action_command(ui.pip_tab, source, PipAction::Close),
            None
        );
        ui.pip_tab = None;
        assert_eq!(
            pip_action_command(ui.pip_tab, source, PipAction::ToggleDetach),
            None
        );
    }

    #[test]
    fn frame_intervals_follow_the_monitor_refresh_rate() {
        for (rate, expected_micros) in [
            (None, 16_667),
            (Some(0), 16_667),
            (Some(29_999), 16_667),
            (Some(30_000), 33_333),
            (Some(60_000), 16_667),
            (Some(120_000), 8_333),
            (Some(144_000), 6_944),
            (Some(240_000), 4_167),
            (Some(360_000), 2_778),
            (Some(1_500_000), 1_000),
        ] {
            assert_eq!(
                frame_interval_from_millihertz(rate),
                Duration::from_micros(expected_micros),
                "{rate:?}"
            );
        }
    }

    #[test]
    fn submenu_hover_retains_each_side_panel_until_a_main_action_is_hovered() {
        use imagine_ui::MainSubmenu;
        let mut ui = UiState {
            menu_open: true,
            ..UiState::default()
        };
        for (submenu, row) in [
            (MainSubmenu::Bookmarks, UiAction::OpenBookmarkPopover),
            (MainSubmenu::History, UiAction::ReopenClosedTabAt(0)),
            (
                MainSubmenu::Passwords,
                UiAction::OpenInternalPage(InternalPage::Passwords),
            ),
            (MainSubmenu::MoreTools, UiAction::SavePage),
            (MainSubmenu::Help, UiAction::OpenHelpCenter),
        ] {
            assert!(update_hover(
                &mut ui,
                Some(UiAction::HoverMainSubmenu(submenu)),
                false,
                true
            ));
            for hover in [
                None,
                Some(UiAction::KeepSubmenuOpen),
                Some(row),
                Some(UiAction::NewTab),
            ] {
                update_hover(&mut ui, hover, false, false);
                assert_eq!(ui.active_submenu, Some(submenu));
            }
            update_hover(&mut ui, None, false, true);
            assert_eq!(ui.active_submenu, Some(submenu));
            assert!(update_hover(
                &mut ui,
                Some(UiAction::NewWindow),
                false,
                true
            ));
            assert_eq!(ui.active_submenu, None);
        }
    }

    #[test]
    fn a_bookmark_row_only_closes_subfolders_when_hovered_in_the_parent() {
        let mut ui = UiState {
            open_bookmark_folder: Some((3, 10.0)),
            ..UiState::default()
        };
        assert!(update_hover(
            &mut ui,
            Some(UiAction::HoverBookmarkSubfolder(4)),
            true,
            false
        ));
        let link = UiAction::OpenBookmark {
            id: 1,
            url: "https://example.org".into(),
        };
        update_hover(&mut ui, Some(link.clone()), false, false);
        assert_eq!(ui.open_bookmark_subfolder, Some(4));
        update_hover(&mut ui, Some(link), true, false);
        assert_eq!(ui.open_bookmark_subfolder, None);
    }

    #[test]
    fn bookmarks_modes_cycle_and_mirror_the_legacy_setting() {
        let mut settings = AppSettings::default();
        for mode in [
            BookmarksBarMode::Always,
            BookmarksBarMode::Never,
            BookmarksBarMode::NewTabOnly,
        ] {
            assert!(change_preferences(
                &mut settings,
                UiAction::ToggleBookmarksBar
            ));
            assert_eq!(settings.bookmarks_bar_mode, mode);
            assert_eq!(settings.show_bookmarks_bar, mode != BookmarksBarMode::Never);
        }
        assert!(change_preferences(
            &mut settings,
            UiAction::SetBookmarksBarMode(BookmarksBarMode::Never)
        ));
        assert!(!settings.show_bookmarks_bar);
        assert_eq!(settings.bookmarks_bar_mode, BookmarksBarMode::Never);
        assert!(change_preferences(
            &mut settings,
            UiAction::ToggleChromeTranslucency
        ));
        assert!(!settings.chrome_translucent);
        for (requested, retained) in [(0, 20), (20, 20), (68, 68), (92, 92), (255, 100)] {
            assert!(change_preferences(
                &mut settings,
                UiAction::SetChromeOpacity(requested)
            ));
            assert_eq!(settings.chrome_opacity, retained);
        }
    }

    #[test]
    fn zoom_actions_work_on_a_native_tab() {
        let mut browser = BrowserState::new_with_defaults(0);
        assert_eq!(
            browser.active_tab_meta().unwrap().engine,
            EngineKind::Native
        );
        assert_eq!(update_tab_zoom(&mut browser, &UiAction::ZoomIn), Some(1.1));
        assert_eq!(update_tab_zoom(&mut browser, &UiAction::ZoomOut), Some(1.0));
        assert_eq!(update_tab_zoom(&mut browser, &UiAction::ZoomOut), Some(0.9));
        assert_eq!(
            update_tab_zoom(&mut browser, &UiAction::ResetZoom),
            Some(1.0)
        );
    }

    #[test]
    fn appearance_controls_change_only_appearance_and_reset_to_defaults() {
        let mut settings = AppSettings {
            default_zoom: 125,
            ..AppSettings::default()
        };
        for action in [
            UiAction::SetTheme(ThemeMode::Dark),
            UiAction::SetLayout(LayoutMode::Vertical),
            UiAction::ToggleHomeButton,
            UiAction::ToggleDownloadsButton,
            UiAction::ToggleBookmarksBar,
            UiAction::ToggleNewTabShortcuts,
            UiAction::ToggleNewTabTintedBg,
        ] {
            let previous = settings.clone();
            assert!(change_preferences(&mut settings, action));
            assert_ne!(settings, previous);
        }
        for accent in AccentColor::ALL {
            assert!(change_preferences(
                &mut settings,
                UiAction::SetAccent(accent)
            ));
            assert_eq!(settings.accent, accent);
        }
        let defaults = AppSettings {
            default_zoom: 125,
            ..AppSettings::default()
        };
        assert!(change_preferences(
            &mut settings,
            UiAction::ResetAppearanceDefaults
        ));
        assert_eq!(settings, defaults);
    }

    #[test]
    fn classic_tabs_autohide_toggles_and_resets_to_enabled() {
        let mut settings = AppSettings {
            layout: LayoutMode::Horizontal,
            ..AppSettings::default()
        };
        assert!(settings.classic_tabs_autohide);
        assert!(change_preferences(
            &mut settings,
            UiAction::ToggleClassicTabsAutohide
        ));
        assert!(!settings.classic_tabs_autohide);
        assert!(change_preferences(
            &mut settings,
            UiAction::ResetAppearanceDefaults
        ));
        assert!(settings.classic_tabs_autohide);
    }

    #[test]
    fn compact_preferences_toggle_pin_and_dismiss_hint() {
        let mut settings = AppSettings::default();
        assert!(!settings.compact_tabs_pinned);
        assert!(!settings.compact_hint_dismissed);
        assert!(change_preferences(
            &mut settings,
            UiAction::ToggleCompactTabsPinned
        ));
        assert!(settings.compact_tabs_pinned);
        assert!(change_preferences(
            &mut settings,
            UiAction::ToggleCompactTabsPinned
        ));
        assert!(!settings.compact_tabs_pinned);
        assert!(change_preferences(
            &mut settings,
            UiAction::DismissCompactHint
        ));
        assert!(settings.compact_hint_dismissed);
    }

    #[test]
    fn settings_controls_feed_the_saved_browser_preferences() {
        let mut settings = AppSettings::default();
        for action in [
            UiAction::SetSearchEngine(SearchEngineId::Qwant),
            UiAction::ToggleAutocompleteUrls,
            UiAction::CycleFontSize,
            UiAction::CycleDefaultZoom,
            UiAction::ToggleThirdPartyCookies,
            UiAction::CycleSafeBrowsing,
            UiAction::ToggleAlwaysHttps,
            UiAction::ToggleDoNotTrack,
            UiAction::CycleStartupBehavior,
        ] {
            assert!(change_preferences(&mut settings, action));
        }
        assert_eq!(settings.search_engine_name, "Qwant");
        assert_eq!(settings.font_size, FontSizeSetting::Large);
        assert_eq!(settings.default_zoom, 110);
        assert_eq!(settings.safe_browsing, SafeBrowsingMode::Enhanced);
        assert_eq!(settings.startup_behavior, StartupBehavior::NewTab);
        assert!(settings.do_not_track);
        assert!(!settings.autocomplete_urls);
        assert!(!settings.block_third_party_cookies);
        assert!(!settings.always_https);
    }

    #[test]
    fn edits_replace_selected_text_and_ignore_control_characters() {
        let mut title = "Ancien favori".to_owned();
        let mut selected = false;
        edit_text(&mut title, &mut selected, EditCmd::SelectAll);
        edit_text(
            &mut title,
            &mut selected,
            EditCmd::Insert("Rust\n é".into()),
        );
        assert_eq!(title, "Rust é");
        edit_text(&mut title, &mut selected, EditCmd::Backspace);
        assert_eq!(title, "Rust ");
        edit_text(&mut title, &mut selected, EditCmd::DeleteWordBackward);
        assert!(title.is_empty());
    }

    #[test]
    fn eco_toggle_restores_standard_memory_delays_from_defaults() {
        let standard = imagine_core::MemoryPolicy::default();
        let mut policy = standard.clone();
        policy.hibernate_on_os_pressure = false;

        assert!(toggle_eco_policy(&mut policy));
        assert_eq!(
            (
                policy.max_live_webviews,
                policy.min_protect_after_active_ms,
                policy.hibernate_after_ms
            ),
            (1, 5_000, 60_000)
        );

        assert!(!toggle_eco_policy(&mut policy));
        assert_eq!(policy.max_live_webviews, standard.max_live_webviews);
        assert_eq!(policy.min_protect_after_active_ms, 60_000);
        assert_eq!(policy.hibernate_after_ms, 300_000);
        assert!(
            !policy.hibernate_on_os_pressure,
            "autres réglages conservés"
        );
    }

    #[test]
    fn main_menu_wheel_hover_and_shortcuts_keep_state_coherent() {
        use imagine_ui::MainSubmenu;

        assert!(!allow_native_shortcut(
            &ShortcutCmd::ToggleMenu,
            true,
            false
        ));
        assert!(!allow_native_shortcut(
            &ShortcutCmd::ToggleMenu,
            false,
            true
        ));
        assert!(allow_native_shortcut(
            &ShortcutCmd::ToggleMenu,
            false,
            false
        ));

        let mut ui = UiState {
            menu_open: true,
            active_submenu: Some(MainSubmenu::Bookmarks),
            main_menu_focus: Some(MainMenuFocus::Submenu {
                submenu: MainSubmenu::Bookmarks,
                index: 1,
            }),
            main_submenu_scroll_y: 40.0,
            ..UiState::default()
        };
        let panels = [
            MainMenuScrollPanel {
                submenu: None,
                rect: Rect {
                    x: 400.0,
                    y: 40.0,
                    width: 288.0,
                    height: 180.0,
                },
                scroll_limit: 200.0,
            },
            MainMenuScrollPanel {
                submenu: Some(MainSubmenu::Bookmarks),
                rect: Rect {
                    x: 40.0,
                    y: 60.0,
                    width: 354.0,
                    height: 180.0,
                },
                scroll_limit: 300.0,
            },
        ];

        // Molette sur le sous-menu : défile uniquement le sous-menu et le laisse ouvert.
        assert_eq!(
            apply_main_menu_wheel(&mut ui, &panels, (100.0, 100.0), -48.0),
            Some(true)
        );
        assert_eq!(ui.main_submenu_scroll_y, 88.0);
        assert_eq!(ui.active_submenu, Some(MainSubmenu::Bookmarks));
        assert_eq!(ui.main_menu_focus, None);

        // Survol hors panneau principal conserve le défilement du sous-menu ouvert.
        update_hover(&mut ui, Some(UiAction::OpenBookmarkPopover), false, false);
        assert_eq!(ui.active_submenu, Some(MainSubmenu::Bookmarks));
        assert_eq!(ui.main_submenu_scroll_y, 88.0);

        // Molette sur le panneau principal : défile et referme le sous-menu ouvert.
        assert_eq!(
            apply_main_menu_wheel(&mut ui, &panels, (450.0, 100.0), -60.0),
            Some(true)
        );
        assert_eq!(ui.main_menu_scroll_y, 60.0);
        assert_eq!(ui.active_submenu, None);
        assert_eq!(ui.main_submenu_scroll_y, 0.0);

        // Sortie du curseur (None) conserve le focus clavier ; survol d'une ligne le remplace.
        ui.main_menu_focus = Some(MainMenuFocus::Main {
            index: 2,
            zoom_slot: 0,
        });
        update_hover(&mut ui, None, false, true);
        assert!(ui.main_menu_focus.is_some());
        assert!(update_hover(&mut ui, Some(UiAction::NewTab), false, true));
        assert_eq!(ui.main_menu_focus, None);

        // Survol de ToggleClassicTabsAutohide ou InstallUpdate referme aussi le sous-menu.
        for action in [UiAction::ToggleClassicTabsAutohide, UiAction::InstallUpdate] {
            ui.active_submenu = Some(MainSubmenu::Help);
            update_hover(&mut ui, Some(action), false, true);
            assert_eq!(ui.active_submenu, None);
        }

        // close_all_menus remet focus et défilements à zéro.
        ui.main_menu_focus = Some(MainMenuFocus::Main {
            index: 1,
            zoom_slot: 2,
        });
        ui.main_menu_scroll_y = 42.0;
        ui.main_submenu_scroll_y = 12.0;
        ui.close_all_menus();
        assert!(!ui.menu_open);
        assert_eq!(ui.main_menu_focus, None);
        assert_eq!(ui.main_menu_scroll_y, 0.0);
        assert_eq!(ui.main_submenu_scroll_y, 0.0);
    }
}
