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
use imagine_ui::tokens::{ease_out_cubic, MotionDuration};
use imagine_ui::{
    action_tooltip_label, build_frame, counted, handle_context_menu_key, handle_main_menu_key,
    handle_onboarding_key, main_menu_keyboard_active, reveal_scroll, BookmarkDragSurface,
    ContextMenuState, FrameOutput, HitBox, MainMenuContext, MainMenuFocus, MainMenuScrollPanel,
    MenuKeyOutcome, MenuNavKey, OnboardingKeyOutcome, OnboardingNavKey, PlatformChrome,
    RenderInput, SplitDividerDragVisual, ToastTone, UiAction, UiState, SPLIT_PANE_PAD,
};
use winit::dpi::{PhysicalPosition, PhysicalSize, Position};
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{CursorIcon, Window};

use crate::compact::{CompactController, CompactPointerInput, CompactTickOutput};
use crate::ctxmenu;
use crate::extensions::{ExtensionAction, ExtensionRegistry};
use crate::motion::{AnimKey, MotionEngine};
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
const TOAST_INFO_DURATION: Duration = Duration::from_millis(2400);
const TOAST_ALERT_DURATION: Duration = Duration::from_millis(4000);
const TOOLTIP_HOVER_DELAY: Duration = Duration::from_millis(500);
const LOAD_BAR_THRESHOLD: Duration = Duration::from_millis(300);
const LOAD_BAR_COMPLETE_DURATION: Duration = Duration::from_millis(120);
const LOAD_BAR_FADE_DURATION: Duration = MotionDuration::FAST;
const LOAD_BAR_CAP: f32 = 0.92;
const LOAD_BAR_TAU_SECS: f32 = 1.4;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MenuAnimKind {
    MainMenu,
    ContextMenu,
    SplitPopover,
    SplitPaneMenu(TabId),
    BookmarkPopover,
    PasswordPicker,
    BookmarkFolder(i64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ActivePageKey {
    tab: TabId,
    engine: EngineKind,
    internal: Option<InternalPage>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct MotionChannels {
    menu_state: Option<MenuAnimKind>,
    omnibox_open: bool,
    dialog_open: bool,
    toast_open: bool,
    find_open: bool,
    password_bar_open: bool,
    active_tab: Option<TabId>,
    active_page: Option<ActivePageKey>,
    toggle_bits: u16,
}

impl MotionChannels {
    pub(super) fn from_state(browser: &BrowserState, ui: &UiState) -> Self {
        let menu_state = if ui.context_menu.is_some() {
            Some(MenuAnimKind::ContextMenu)
        } else if ui.split_popover_open {
            Some(MenuAnimKind::SplitPopover)
        } else if let Some((tab, _)) = ui.split_pane_menu {
            Some(MenuAnimKind::SplitPaneMenu(tab))
        } else if ui.bookmark_popover.is_some() {
            Some(MenuAnimKind::BookmarkPopover)
        } else if ui.password_picker_open {
            Some(MenuAnimKind::PasswordPicker)
        } else if let Some((id, _)) = ui.open_bookmark_folder {
            Some(MenuAnimKind::BookmarkFolder(id))
        } else if ui.menu_open {
            Some(MenuAnimKind::MainMenu)
        } else {
            None
        };
        let active_page = browser.active_tab_meta().map(|t| ActivePageKey {
            tab: t.id,
            engine: t.engine,
            internal: (t.engine == EngineKind::Native)
                .then(|| InternalPage::from_url(&t.url))
                .flatten(),
        });
        Self {
            menu_state,
            omnibox_open: ui.omnibox_open,
            dialog_open: dialog_open(ui),
            toast_open: ui.toast.is_some(),
            find_open: ui.find_open,
            password_bar_open: ui.pending_password.is_some(),
            active_tab: browser.active_tab,
            active_page,
            toggle_bits: toggle_bits_from(browser),
        }
    }
}

fn dialog_open(ui: &UiState) -> bool {
    ui.pending_confirmation.is_some()
        || ui.extension_pending.is_some()
        || ui.webextension_pending.is_some()
        || ui.extension_pending_remove.is_some()
        || ui.add_bookmark_modal_open
        || ui.new_folder_modal_open
        || ui.add_password_open
        || ui.add_shortcut_open
}

fn toggle_states(browser: &BrowserState) -> [(bool, UiAction); 15] {
    let s = &browser.settings;
    [
        (s.classic_tabs_autohide, UiAction::ToggleClassicTabsAutohide),
        (s.compact_tabs_pinned, UiAction::ToggleCompactTabsPinned),
        (s.show_home_button, UiAction::ToggleHomeButton),
        (s.show_downloads_button, UiAction::ToggleDownloadsButton),
        (s.chrome_translucent, UiAction::ToggleChromeTranslucency),
        (s.show_newtab_shortcuts, UiAction::ToggleNewTabShortcuts),
        (s.newtab_tinted_bg, UiAction::ToggleNewTabTintedBg),
        (s.autocomplete_urls, UiAction::ToggleAutocompleteUrls),
        (s.adblock_enabled, UiAction::ToggleAdblock),
        (
            s.google_suggestions_enabled,
            UiAction::ToggleGoogleSuggestions,
        ),
        (s.always_https, UiAction::ToggleAlwaysHttps),
        (s.do_not_track, UiAction::ToggleDoNotTrack),
        (
            s.startup_behavior == StartupBehavior::RestoreSession,
            UiAction::ToggleRestoreTabs,
        ),
        (s.launch_at_login, UiAction::ToggleLaunchAtLogin),
        (
            s.memory_policy.max_live_webviews <= 1,
            UiAction::ToggleEcoMode,
        ),
    ]
}

fn toggle_bits_from(browser: &BrowserState) -> u16 {
    toggle_states(browser)
        .into_iter()
        .enumerate()
        .fold(
            0_u16,
            |acc, (bit, (on, _))| {
                if on {
                    acc | (1_u16 << bit)
                } else {
                    acc
                }
            },
        )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PressDisposition {
    Immediate,
    Deferred,
}

fn classify_press_action(
    action: &UiAction,
    on_tab_bar: bool,
    has_tab: bool,
    has_bookmark_preview: bool,
) -> PressDisposition {
    match action {
        UiAction::StartWindowDrag
        | UiAction::StartSplitDividerDrag(_)
        | UiAction::DragChromeOpacitySlider
        | UiAction::DragCurrentUrl
        | UiAction::NoOp
        | UiAction::KeepSubmenuOpen
        | UiAction::HoverMainSubmenu(_)
        | UiAction::HoverBookmarkSubfolder(_) => PressDisposition::Immediate,
        UiAction::ActivateTab(_) | UiAction::ActivateSplitPane(_) if on_tab_bar && has_tab => {
            PressDisposition::Immediate
        }
        UiAction::OpenBookmark { .. } if has_bookmark_preview => PressDisposition::Immediate,
        _ => PressDisposition::Deferred,
    }
}

/// Événements qui renseignent la présence du pointeur dans la fenêtre.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PointerSignal {
    Moved,
    Left,
    Pressed,
}

/// Un appui prouve la présence du pointeur : l'apparition d'un overlay peut émettre un
/// `CursorLeft` sans qu'aucun `CursorMoved` ne suive avant le clic.
fn pointer_in_window(signal: PointerSignal) -> bool {
    signal != PointerSignal::Left
}

/// Contrôle visé par un relâchement ; aucun si le pointeur a quitté la fenêtre.
fn release_hit(cursor_in_window: bool, hit: impl FnOnce() -> Option<UiAction>) -> Option<UiAction> {
    cursor_in_window.then(hit).flatten()
}

fn handle_deferred_release(
    ui: &mut UiState,
    hit: Option<UiAction>,
    absorbed: bool,
) -> (bool, Option<UiAction>) {
    if absorbed {
        return (ui.cancel_press(), None);
    }
    if ui.pressed_action.is_none() {
        return (false, None);
    }
    (true, ui.release_press(hit.as_ref()))
}

/// Nom affiché d'un téléchargement : celui du fichier, sinon celui de l'adresse. Jamais vide.
fn download_name(path: &str, url: &str) -> String {
    let file = std::path::Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned());
    let address = url.split(['?', '#']).next().unwrap_or_default();
    file.as_deref()
        .into_iter()
        .chain(address.trim_end_matches('/').rsplit('/').next())
        .map(str::trim)
        .find(|name| !name.is_empty())
        .unwrap_or("fichier")
        .to_owned()
}

/// `true` si l'événement de fin concerne `item`. WebKit (macOS) ne transmet jamais le chemin :
/// l'adresse suffit alors.
fn completes_download(item: &DownloadItem, url: &str, path: &str) -> bool {
    item.status == DownloadStatus::InProgress
        && item.url == url
        && (path.is_empty() || item.path == path)
}

fn bookmark_offsets_pending(
    offsets: &HashMap<i64, (f32, f32)>,
    targets: &HashMap<i64, (f32, f32)>,
) -> bool {
    targets.iter().any(|(id, target)| {
        *target != (0.0, 0.0) && offsets.get(id).copied().unwrap_or_default() != *target
    }) || offsets.iter().any(|(id, offset)| {
        *offset != (0.0, 0.0) && targets.get(id).copied().unwrap_or_default() != *offset
    })
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum FocusOrigin {
    Control {
        action: UiAction,
        keyboard_visible: bool,
    },
    WebView,
}

#[derive(Clone, Debug, PartialEq)]
enum FocusRestoreDecision {
    RestoreControl {
        action: UiAction,
        keyboard_visible: bool,
    },
    RestoreWebView,
    NoOp,
}

fn decide_focus_restore(
    origin: FocusOrigin,
    frame: Option<&FrameOutput>,
    ui: &UiState,
    active_is_webview: bool,
) -> FocusRestoreDecision {
    match origin {
        FocusOrigin::Control {
            action,
            keyboard_visible,
        } => {
            let still_present =
                frame.is_some_and(|f| f.keyboard_targets(ui).iter().any(|hb| hb.action == action));
            if still_present {
                FocusRestoreDecision::RestoreControl {
                    action,
                    keyboard_visible,
                }
            } else if active_is_webview {
                FocusRestoreDecision::RestoreWebView
            } else {
                FocusRestoreDecision::NoOp
            }
        }
        FocusOrigin::WebView => {
            if active_is_webview {
                FocusRestoreDecision::RestoreWebView
            } else {
                FocusRestoreDecision::NoOp
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
enum LoadTrackerPhase {
    #[default]
    Idle,
    /// Chargement < 300 ms : barre masquée pour éviter le flash sur pages locales/cache.
    Pending { started_at: Instant },
    /// Chargement >= 300 ms : progression asymptotique pilotée uniquement par le temps écoulé.
    Active { started_at: Instant, progress: f32 },
    /// Chargement terminé : interpolation vers 1,0 puis fondu de sortie (140 ms).
    Completing { from: f32, started_at: Instant },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct LoadProgressStep {
    progress: f32,
    alpha: f32,
    dirty: bool,
    loading_active: bool,
    animating: bool,
    next_deadline: Option<Instant>,
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct LoadProgressTracker {
    phase: LoadTrackerPhase,
}

impl LoadProgressTracker {
    pub(super) fn start(&mut self, now: Instant) {
        self.phase = LoadTrackerPhase::Pending { started_at: now };
    }

    pub(super) fn reset(&mut self) {
        self.phase = LoadTrackerPhase::Idle;
    }

    fn asymptotic_progress(elapsed: Duration) -> f32 {
        let past = elapsed.saturating_sub(LOAD_BAR_THRESHOLD).as_secs_f32();
        let raw = 0.04 + (LOAD_BAR_CAP - 0.04) * (1.0 - (-past / LOAD_BAR_TAU_SECS).exp());
        raw.clamp(0.04, LOAD_BAR_CAP)
    }

    pub(super) fn is_fading(&self, reduced_motion: bool) -> bool {
        !reduced_motion && matches!(self.phase, LoadTrackerPhase::Completing { .. })
    }

    pub(super) fn timed_out(&self, now: Instant) -> bool {
        match self.phase {
            LoadTrackerPhase::Pending { started_at }
            | LoadTrackerPhase::Active { started_at, .. } => {
                now.saturating_duration_since(started_at) >= LOAD_TIMEOUT
            }
            LoadTrackerPhase::Idle | LoadTrackerPhase::Completing { .. } => false,
        }
    }

    pub(super) fn step(
        &mut self,
        is_loading: bool,
        now: Instant,
        reduced_motion: bool,
        current_progress: f32,
        current_alpha: f32,
    ) -> LoadProgressStep {
        if is_loading {
            match self.phase {
                LoadTrackerPhase::Idle | LoadTrackerPhase::Completing { .. } => {
                    self.phase = LoadTrackerPhase::Pending { started_at: now };
                    LoadProgressStep {
                        progress: 0.0,
                        alpha: 1.0,
                        dirty: current_progress > 0.0 || (current_alpha - 1.0).abs() > 0.001,
                        loading_active: false,
                        animating: false,
                        next_deadline: Some(now + LOAD_BAR_THRESHOLD),
                    }
                }
                LoadTrackerPhase::Pending { started_at } => {
                    let elapsed = now.saturating_duration_since(started_at);
                    if elapsed < LOAD_BAR_THRESHOLD {
                        LoadProgressStep {
                            progress: 0.0,
                            alpha: 1.0,
                            dirty: current_progress > 0.0 || (current_alpha - 1.0).abs() > 0.001,
                            loading_active: false,
                            animating: false,
                            next_deadline: Some(started_at + LOAD_BAR_THRESHOLD),
                        }
                    } else {
                        let progress = Self::asymptotic_progress(elapsed);
                        self.phase = LoadTrackerPhase::Active {
                            started_at,
                            progress,
                        };
                        LoadProgressStep {
                            progress,
                            alpha: 1.0,
                            dirty: true,
                            loading_active: !reduced_motion,
                            animating: false,
                            next_deadline: None,
                        }
                    }
                }
                LoadTrackerPhase::Active {
                    started_at,
                    progress: prev,
                } => {
                    let elapsed = now.saturating_duration_since(started_at);
                    let progress = Self::asymptotic_progress(elapsed);
                    let changed = (progress - prev).abs() > 0.001
                        || (current_progress - progress).abs() > 0.001;
                    let still_advancing = !reduced_motion && progress < LOAD_BAR_CAP - 0.001;
                    self.phase = LoadTrackerPhase::Active {
                        started_at,
                        progress,
                    };
                    LoadProgressStep {
                        progress,
                        alpha: 1.0,
                        dirty: changed,
                        loading_active: still_advancing,
                        animating: false,
                        next_deadline: None,
                    }
                }
            }
        } else {
            match self.phase {
                LoadTrackerPhase::Idle | LoadTrackerPhase::Pending { .. } => {
                    self.phase = LoadTrackerPhase::Idle;
                    LoadProgressStep {
                        progress: 0.0,
                        alpha: 1.0,
                        dirty: current_progress > 0.0 || (current_alpha - 1.0).abs() > 0.001,
                        loading_active: false,
                        animating: false,
                        next_deadline: None,
                    }
                }
                LoadTrackerPhase::Active { progress, .. } => {
                    if reduced_motion {
                        self.phase = LoadTrackerPhase::Idle;
                        LoadProgressStep {
                            progress: 0.0,
                            alpha: 1.0,
                            dirty: true,
                            loading_active: false,
                            animating: false,
                            next_deadline: None,
                        }
                    } else {
                        self.phase = LoadTrackerPhase::Completing {
                            from: progress,
                            started_at: now,
                        };
                        LoadProgressStep {
                            progress,
                            alpha: 1.0,
                            dirty: true,
                            loading_active: false,
                            animating: true,
                            next_deadline: None,
                        }
                    }
                }
                LoadTrackerPhase::Completing { from, started_at } => {
                    if reduced_motion {
                        self.phase = LoadTrackerPhase::Idle;
                        return LoadProgressStep {
                            progress: 0.0,
                            alpha: 1.0,
                            dirty: true,
                            loading_active: false,
                            animating: false,
                            next_deadline: None,
                        };
                    }
                    let elapsed = now.saturating_duration_since(started_at);
                    let total = LOAD_BAR_COMPLETE_DURATION + LOAD_BAR_FADE_DURATION;
                    if elapsed < LOAD_BAR_COMPLETE_DURATION {
                        let t = (elapsed.as_secs_f32() / LOAD_BAR_COMPLETE_DURATION.as_secs_f32())
                            .clamp(0.0, 1.0);
                        let progress = from + (1.0 - from) * ease_out_cubic(t);
                        LoadProgressStep {
                            progress,
                            alpha: 1.0,
                            dirty: true,
                            loading_active: false,
                            animating: true,
                            next_deadline: None,
                        }
                    } else if elapsed < total {
                        let fade_elapsed = elapsed - LOAD_BAR_COMPLETE_DURATION;
                        let t = (fade_elapsed.as_secs_f32() / LOAD_BAR_FADE_DURATION.as_secs_f32())
                            .clamp(0.0, 1.0);
                        let alpha = (1.0 - ease_out_cubic(t)).clamp(0.0, 1.0);
                        LoadProgressStep {
                            progress: 1.0,
                            alpha,
                            dirty: true,
                            loading_active: false,
                            animating: true,
                            next_deadline: None,
                        }
                    } else {
                        self.phase = LoadTrackerPhase::Idle;
                        LoadProgressStep {
                            progress: 0.0,
                            alpha: 1.0,
                            dirty: true,
                            loading_active: false,
                            animating: false,
                            next_deadline: None,
                        }
                    }
                }
            }
        }
    }
}

fn earliest_deadline<I>(deadlines: I) -> Option<Instant>
where
    I: IntoIterator<Item = Option<Instant>>,
{
    deadlines.into_iter().flatten().min()
}

/// Vue que la molette et le clavier font défiler.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScrollView {
    Onboarding,
    Customize,
    Page,
    Reader,
}

/// Zone défilante d'une image : son cadre et la borne exacte de son défilement.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ScrollArea {
    view: ScrollView,
    viewport: Rect,
    max: f32,
}

impl ScrollArea {
    fn new(view: ScrollView, viewport: Option<Rect>, max: f32) -> Option<Self> {
        viewport.map(|viewport| Self {
            view,
            viewport,
            max: max.max(0.0),
        })
    }

    fn onboarding(frame: &FrameOutput) -> Option<Self> {
        Self::new(
            ScrollView::Onboarding,
            frame.onboarding_scroll_viewport,
            frame.onboarding_max_scroll_y,
        )
    }

    fn customize(frame: &FrameOutput) -> Option<Self> {
        Self::new(
            ScrollView::Customize,
            frame.customize_scroll_viewport,
            frame.customize_max_scroll_y,
        )
    }

    /// Page de l'onglet actif. Sans page défilable, l'image recopie dans ces champs ceux de
    /// Personnaliser : ils ne décrivent alors pas `page_scroll_y`.
    fn page(frame: &FrameOutput, browser: &BrowserState) -> Option<Self> {
        let reader = browser
            .active_tab_meta()
            .is_some_and(|tab| tab.engine == EngineKind::Reader);
        Self::new(
            if reader {
                ScrollView::Reader
            } else {
                ScrollView::Page
            },
            frame
                .page_scroll_viewport
                .filter(|_| frame.page_scroll_viewport != frame.customize_scroll_viewport),
            frame.page_max_scroll_y,
        )
    }

    fn offset(self, ui: &UiState) -> f32 {
        scroll_offset(ui, self.view).clamp(0.0, self.max)
    }

    fn scrolled_by(self, ui: &UiState, delta: f32) -> f32 {
        (self.offset(ui) + delta).clamp(0.0, self.max)
    }

    fn after_key(self, ui: &UiState, key: ScrollKey) -> f32 {
        // Une page garde un dixième de la vue précédente comme repère de lecture.
        let page = self.viewport.height * 0.9;
        match key {
            ScrollKey::PageUp => self.scrolled_by(ui, -page),
            ScrollKey::PageDown => self.scrolled_by(ui, page),
            ScrollKey::Home => 0.0,
            ScrollKey::End => self.max,
        }
    }
}

fn scroll_offset(ui: &UiState, view: ScrollView) -> f32 {
    match view {
        ScrollView::Onboarding => ui.onboarding.as_ref().map_or(0.0, |state| state.scroll_y),
        ScrollView::Customize => ui.customize_scroll_y,
        ScrollView::Page => ui.page_scroll_y,
        ScrollView::Reader => ui.reader_scroll_y,
    }
}

/// Mémorise le défilement d'une vue ; `true` s'il change.
fn set_scroll_offset(ui: &mut UiState, view: ScrollView, y: f32) -> bool {
    let offset = match view {
        ScrollView::Onboarding => match ui.onboarding.as_mut() {
            Some(state) => &mut state.scroll_y,
            None => return false,
        },
        ScrollView::Customize => &mut ui.customize_scroll_y,
        ScrollView::Page => &mut ui.page_scroll_y,
        ScrollView::Reader => &mut ui.reader_scroll_y,
    };
    let changed = *offset != y;
    *offset = y;
    changed
}

/// Défilements mémorisés hors des bornes de `frame`, avec leur valeur corrigée. Une vue absente de
/// l'image (plein écran, article en cours de chargement) garde sa position.
fn scroll_corrections(
    frame: &FrameOutput,
    browser: &BrowserState,
    ui: &UiState,
) -> Vec<(ScrollView, f32)> {
    [
        ScrollArea::onboarding(frame),
        ScrollArea::customize(frame),
        ScrollArea::page(frame, browser),
    ]
    .into_iter()
    .flatten()
    .filter(|area| scroll_offset(ui, area.view) != area.offset(ui))
    .map(|area| (area.view, area.offset(ui)))
    .collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum WheelTarget {
    /// Zone bornée sous le pointeur, ou `None` si rien n'y défile.
    Area(Option<ScrollArea>),
    /// Panneau Split inactif : l'image ne décrit pas sa borne.
    InactivePane,
}

fn wheel_target(frame: &FrameOutput, browser: &BrowserState, point: (f32, f32)) -> WheelTarget {
    if frame
        .customize_panel_rect
        .is_some_and(|panel| contains(panel, point))
    {
        return WheelTarget::Area(ScrollArea::customize(frame));
    }
    let over_active_pane = frame
        .pane_rects
        .iter()
        .any(|&(id, rect)| browser.active_tab == Some(id) && contains(rect, point));
    if frame.split_active && !over_active_pane {
        return WheelTarget::InactivePane;
    }
    WheelTarget::Area(ScrollArea::page(frame, browser))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScrollKey {
    PageUp,
    PageDown,
    Home,
    End,
}

fn scroll_key(key: &Key, modifiers: ModifiersState) -> Option<ScrollKey> {
    if !modifiers.is_empty() {
        return None;
    }
    match key {
        Key::Named(NamedKey::PageUp) => Some(ScrollKey::PageUp),
        Key::Named(NamedKey::PageDown) => Some(ScrollKey::PageDown),
        Key::Named(NamedKey::Home) => Some(ScrollKey::Home),
        Key::Named(NamedKey::End) => Some(ScrollKey::End),
        _ => None,
    }
}

/// Aucun menu, formulaire ni boîte de dialogue ne recouvre la page. Le champ de saisie actif est
/// vérifié à part.
fn page_receives_scroll_keys(ui: &UiState) -> bool {
    !ui_wants_overlay(ui)
        && !ui.form_open()
        && ui.confirmation_actions().is_none()
        && ui.extension_pending_catalog.is_none()
}

/// Vue visée par les touches de défilement : Personnaliser s'il a le focus ou le pointeur, ou si
/// la page tient déjà à l'écran ; sinon la page.
fn keyboard_scroll_area(
    frame: &FrameOutput,
    browser: &BrowserState,
    ui: &UiState,
    pointer: (f32, f32),
) -> Option<ScrollArea> {
    if ui.onboarding.is_some() {
        return ScrollArea::onboarding(frame);
    }
    let page = ScrollArea::page(frame, browser);
    let in_customize = ui
        .focused_action
        .as_ref()
        .is_some_and(|focus| has_target(&frame.customize_focus_targets, focus))
        || frame
            .customize_panel_rect
            .is_some_and(|panel| contains(panel, pointer));
    if in_customize || page.is_none_or(|area| area.max <= 0.0) {
        ScrollArea::customize(frame).or(page)
    } else {
        page
    }
}

fn has_target(targets: &[HitBox], action: &UiAction) -> bool {
    targets.iter().any(|target| target.action == *action)
}

/// Prochain contrôle au clavier, avec le défilement qui l'amène à l'écran s'il en sort.
#[derive(Clone, Debug, PartialEq)]
struct FocusMove {
    action: UiAction,
    reveal: Option<(ScrollView, f32)>,
}

fn next_keyboard_focus(
    frame: &FrameOutput,
    browser: &BrowserState,
    ui: &UiState,
    backwards: bool,
) -> Option<FocusMove> {
    let mut targets = frame.keyboard_targets(ui);
    let count = targets.len();
    if count == 0 {
        return None;
    }
    let current = current_focus_anchor(ui)
        .and_then(|action| targets.iter().position(|target| target.action == action));
    let next = match (current, backwards) {
        (Some(i), false) => (i + 1) % count,
        (Some(i), true) => (i + count - 1) % count,
        (None, false) => 0,
        (None, true) => count - 1,
    };
    let target = targets.swap_remove(next);
    // Personnaliser d'abord : une page sans défilement propre recopie ses cibles.
    let area = if has_target(&frame.customize_focus_targets, &target.action) {
        ScrollArea::customize(frame)
    } else if has_target(&frame.page_focus_targets, &target.action) {
        ScrollArea::page(frame, browser)
    } else {
        None
    };
    let reveal = area.and_then(|area| {
        let from = area.offset(ui);
        let y = reveal_scroll(area.viewport, target.rect, from, area.max);
        (y != from).then_some((area.view, y))
    });
    Some(FocusMove {
        action: target.action,
        reveal,
    })
}

/// L'interface demande un menu, une bulle ou une boîte au-dessus de la page.
fn ui_wants_overlay(ui: &UiState) -> bool {
    ui.omnibox_open
        || ui.menu_open
        || ui.context_menu.is_some()
        || ui.bookmark_popover.is_some()
        || ui.open_bookmark_folder.is_some()
        || ui.password_picker_open
        || ui.split_popover_open
        || ui.split_pane_menu.is_some()
        || ui.pending_confirmation.is_some()
}

fn onboarding_nav_key(event: &KeyEvent, modifiers: ModifiersState) -> Option<OnboardingNavKey> {
    if !(modifiers & !ModifiersState::SHIFT).is_empty() {
        return None;
    }
    match event.logical_key {
        Key::Named(NamedKey::Tab) => Some(if modifiers.shift_key() {
            OnboardingNavKey::BackTab
        } else {
            OnboardingNavKey::Tab
        }),
        Key::Named(NamedKey::ArrowLeft) if modifiers.is_empty() => Some(OnboardingNavKey::Left),
        Key::Named(NamedKey::ArrowRight) if modifiers.is_empty() => Some(OnboardingNavKey::Right),
        Key::Named(NamedKey::ArrowUp) if modifiers.is_empty() => Some(OnboardingNavKey::Up),
        Key::Named(NamedKey::ArrowDown) if modifiers.is_empty() => Some(OnboardingNavKey::Down),
        Key::Named(NamedKey::Enter) if modifiers.is_empty() && !event.repeat => {
            Some(OnboardingNavKey::Enter)
        }
        Key::Named(NamedKey::Space) if modifiers.is_empty() && !event.repeat => {
            Some(OnboardingNavKey::Space)
        }
        Key::Character(ref s) if s == " " && modifiers.is_empty() && !event.repeat => {
            Some(OnboardingNavKey::Space)
        }
        Key::Named(NamedKey::Escape) if modifiers.is_empty() && !event.repeat => {
            Some(OnboardingNavKey::Escape)
        }
        _ => None,
    }
}

fn current_focus_anchor(ui: &UiState) -> Option<UiAction> {
    if let Some(action) = &ui.focused_action {
        return Some(action.clone());
    }
    if ui.bookmark_popover.is_some() {
        Some(UiAction::FocusBookmarkPopoverTitle)
    } else if ui.add_bookmark_modal_open {
        Some(UiAction::FocusAddBookmarkField(
            ui.add_bookmark_field.min(1),
        ))
    } else if ui.new_folder_modal_open {
        Some(UiAction::FocusNewFolderField)
    } else if ui.add_password_open {
        Some(UiAction::FocusAddPasswordField(
            ui.add_password_field.min(2),
        ))
    } else if ui.add_shortcut_open {
        Some(if ui.add_shortcut_focus_url {
            UiAction::FocusAddShortcutUrl
        } else {
            UiAction::FocusAddShortcutTitle
        })
    } else if ui.find_open {
        Some(UiAction::OpenFindInPage)
    } else if ui.bookmarks_search_focused {
        Some(UiAction::FocusBookmarksSearch)
    } else if ui.settings_search_focused {
        Some(UiAction::FocusSettingsSearch)
    } else if ui.history_search_focused {
        Some(UiAction::FocusHistorySearch)
    } else {
        None
    }
}

fn action_opens_transient_layer(action: &UiAction, ui: &UiState) -> bool {
    match action {
        UiAction::ToggleMenu => !ui.menu_open,
        UiAction::OpenBookmarkPopover => ui.bookmark_popover.is_none(),
        UiAction::TogglePasswordPicker => !ui.password_picker_open,
        UiAction::ToggleSplitPopover => !ui.split_popover_open,
        UiAction::TogglePaneMenu(tab) => !ui.split_pane_menu.is_some_and(|(id, _)| id == *tab),
        UiAction::OpenOmnibox
        | UiAction::OpenNewTabSearch
        | UiAction::DragCurrentUrl
        | UiAction::PaneOpenOmnibox(_)
        | UiAction::SplitPickerFocusInput(_)
        | UiAction::ExpandCompactPill
        | UiAction::OpenFindInPage
        | UiAction::OpenEditBookmarkPopover(_)
        | UiAction::OpenBookmarkRowMenu(_)
        | UiAction::OpenBookmarkBarFolder { .. }
        | UiAction::OpenSplitPopoverFromPane
        | UiAction::OpenAddBookmarkModal
        | UiAction::OpenNewFolderModal
        | UiAction::OpenAddPassword
        | UiAction::OpenAddShortcut
        | UiAction::PasteIntoOmnibox
        | UiAction::RequestRemoveExtension(_)
        | UiAction::AddExtension
        | UiAction::InstallCatalogExtension(_)
        | UiAction::OpenCustomize
        | UiAction::ClearHistory
        | UiAction::ClearBrowsingData
        | UiAction::DeletePassword(_)
        | UiAction::DeleteSelectedBookmarks
        | UiAction::DeleteBookmarkFolder(_) => true,
        _ => false,
    }
}

fn next_wakeup_delay(
    animating: bool,
    loading: bool,
    busy: bool,
    frame_interval: Duration,
    next_deadline: Option<Instant>,
    now: Instant,
) -> Duration {
    let mut delay = if animating {
        frame_interval
    } else if loading {
        TICK_LOADING
    } else if busy {
        TICK_ACTIVE
    } else {
        TICK_IDLE
    };
    if let Some(deadline) = next_deadline {
        delay = delay.min(deadline.saturating_duration_since(now));
    }
    delay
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
    reduced_motion: bool,
    motion: MotionEngine,
    motion_channels: MotionChannels,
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
    cursor_in_window: bool,
    /// Windows : le curseur est sur le bord haut de redimensionnement, sans `CursorMoved` client.
    resize_edge_hover: bool,
    title_bar_click: Option<TitleBarClick>,
    overlay_cursor: (f32, f32),
    last_overlay_pos: Option<PhysicalPosition<f64>>,
    last_frame: Option<FrameOutput>,
    dirty: bool,
    /// Reprendre le focus clavier pour la chrome après la prochaine synchro de la WebView.
    focus_chrome_pending: bool,
    load_tracker: LoadProgressTracker,
    focus_origin: Option<FocusOrigin>,
    pending_focus_restore: Option<FocusOrigin>,
    hover_tooltip_deadline: Option<Instant>,
    hover_tooltip_action: Option<UiAction>,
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

    pub(super) fn show_toast_with_tone(&mut self, msg: impl Into<String>, tone: ToastTone) {
        let now = Instant::now();
        let duration = match tone {
            ToastTone::Info | ToastTone::Success => TOAST_INFO_DURATION,
            ToastTone::Warning | ToastTone::Error => TOAST_ALERT_DURATION,
        };
        match tone {
            ToastTone::Info => self.win.ui.show_info_toast(msg),
            ToastTone::Success => self.win.ui.show_success_toast(msg),
            ToastTone::Warning => self.win.ui.show_warning_toast(msg),
            ToastTone::Error => self.win.ui.show_error_toast(msg),
        }
        self.win.toast_until = Some(now + duration);
        self.win.motion.start(
            AnimKey::Toast,
            0.0,
            1.0,
            MotionDuration::FAST,
            now,
            self.win.reduced_motion,
        );
        self.win.motion.sync_snapshot(&mut self.win.ui.motion);
        self.win.motion_channels.toast_open = true;
        self.win.dirty = true;
    }

    pub(super) fn show_toast(&mut self, msg: impl Into<String>) {
        self.show_toast_with_tone(msg, ToastTone::Info);
    }

    pub(super) fn show_success_toast(&mut self, msg: impl Into<String>) {
        self.show_toast_with_tone(msg, ToastTone::Success);
    }

    pub(super) fn show_warning_toast(&mut self, msg: impl Into<String>) {
        self.show_toast_with_tone(msg, ToastTone::Warning);
    }

    pub(super) fn show_error_toast(&mut self, msg: impl Into<String>) {
        self.show_toast_with_tone(msg, ToastTone::Error);
    }

    pub(super) fn schedule_focus_restore_if_idle(&mut self) {
        if !self.win.has_transient_layer() && self.win.ui.onboarding.is_none() {
            if let Some(origin) = self.win.focus_origin.take() {
                self.win.pending_focus_restore = Some(origin);
                self.win.dirty = true;
            }
        }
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
                    let filename = download_name(&path, &url);
                    let id = self.shared.next_download_id;
                    self.shared.next_download_id += 1;
                    self.shared.downloads.push(DownloadItem {
                        id,
                        url,
                        filename: filename.clone(),
                        path,
                        status: DownloadStatus::InProgress,
                        started_at_ms: now_ms(),
                        received_bytes: 0,
                        total_bytes: 0,
                    });
                    self.show_toast(format!("Téléchargement : {filename}"));
                }
                TabSideEffect::DownloadCompleted {
                    url, path, success, ..
                } => {
                    let item = self
                        .shared
                        .downloads
                        .iter_mut()
                        .rev()
                        .find(|d| completes_download(d, &url, &path));
                    let name = item
                        .as_ref()
                        .map_or_else(|| download_name(&path, &url), |d| d.filename.clone());
                    if let Some(d) = item {
                        if success {
                            if let Ok(meta) = std::fs::metadata(&d.path) {
                                let len = meta.len();
                                d.received_bytes = len;
                                d.total_bytes = len;
                            }
                            d.status = DownloadStatus::Completed;
                        } else {
                            d.status = DownloadStatus::Failed("Échec du téléchargement".into());
                        }
                    }
                    if success {
                        self.show_success_toast(format!("Téléchargé : {name}"));
                    } else {
                        self.show_error_toast(format!("Échec du téléchargement : {name}"));
                    }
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

    fn show_pip_toast(&mut self, message: &'static str, tone: ToastTone) {
        self.show_toast_with_tone(message, tone);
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
                            ToastTone::Info,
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
            PipAction::Unavailable => {
                self.show_pip_toast("Aucune vidéo détectée sur cette page", ToastTone::Warning)
            }
        }
    }

    fn toggle_tab_pip(&mut self, tab: TabId) {
        if self.win.ui.pip_tab == Some(tab) {
            self.stop_pip(tab, true);
        } else if !self.win.ui.content_fullscreen && self.win.browser.tab(tab).is_some() {
            if self.shared.tabs.request_pip(tab) {
                self.win.browser.mark_tab_live(tab);
            } else {
                self.show_pip_toast("Aucune vidéo détectée sur cette page", ToastTone::Warning);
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
        self.win.ui.clear_focus();
        self.win.focus_origin = None;
        self.win.pending_focus_restore = None;
        self.win.clear_hover_tooltip();
        self.win.ui.reader_scroll_y = self
            .win
            .browser
            .active_tab_meta()
            .map_or(0.0, |t| t.scroll_y as f32);
        self.win.ui.find_results = None;
        self.win.ui.load_progress = 0.0;
        self.win.ui.load_progress_alpha = 1.0;
        self.win.load_tracker.reset();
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
        self.store_reader_scroll(tab, y);
        self.win.note_compact_activity(Instant::now());
        self.win.dirty = true;
    }

    fn store_reader_scroll(&mut self, tab: TabId, y: f32) {
        if let Some(meta) = self.win.browser.tabs.iter_mut().find(|meta| meta.id == tab) {
            meta.scroll_y = f64::from(y);
        }
        self.win.reader_scrolls.insert(tab, y);
        if self.win.browser.active_tab == Some(tab) {
            // Reste juste à la sortie du Split (vue unique lue depuis `ui.reader_scroll_y`).
            self.win.ui.reader_scroll_y = y;
        }
        if self.win.compact.update_reader_scroll(tab, y) {
            self.sync_compact_active_tab();
        }
    }

    /// Défile `area` de `delta`, sans jamais sortir de son contenu.
    fn scroll_area_by(&mut self, area: Option<ScrollArea>, delta: f32) {
        if let Some(area) = area {
            self.scroll_to(area.view, area.scrolled_by(&self.win.ui, delta));
        }
    }

    fn scroll_to(&mut self, view: ScrollView, y: f32) {
        match (view, self.win.browser.active_tab) {
            (ScrollView::Reader, Some(tab)) => self.apply_reader_scroll(tab, y),
            _ => self.win.dirty |= set_scroll_offset(&mut self.win.ui, view, y),
        }
    }

    /// Page préc./suiv., Début et Fin sur la vue défilable au premier plan. `false` si aucune ne
    /// défile : la touche garde alors son rôle habituel.
    fn scroll_by_key(&mut self, key: ScrollKey) -> bool {
        let Some(area) = self.win.last_frame.as_ref().and_then(|frame| {
            keyboard_scroll_area(frame, &self.win.browser, &self.win.ui, self.win.cursor)
        }) else {
            return false;
        };
        self.scroll_to(area.view, area.after_key(&self.win.ui, key));
        true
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
            self.win.reduced_motion,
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
            reduce_motion: self.win.reduced_motion,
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
        self.win.tick_bookmark_animation();
        let (split_dirty, _) =
            self.win
                .split_anim
                .step(&mut self.win.ui, now, self.win.reduced_motion);
        self.win.dirty |= split_dirty;
        let compact_tick = self.win.tick_compact(now);
        if self.win.toast_until.is_some_and(|t| now >= t) {
            self.win.toast_until = None;
            self.win.ui.toast = None;
            self.win.dirty = true;
        }
        if self.win.hover_tooltip_deadline.is_some_and(|t| now >= t) {
            self.win.hover_tooltip_deadline = None;
            if self.win.tooltip_hover_still_valid() {
                self.win.ui.hover_tooltip_visible = true;
                self.win.dirty = true;
            }
        }
        self.win.observe_motion_transitions(now);
        self.win.dirty |= self.win.step_motion(now);

        let mut loading = self
            .win
            .browser
            .active_tab_meta()
            .is_some_and(|t| t.is_loading);
        if loading && self.win.load_tracker.timed_out(now) {
            // Anti-blocage : un site qui n'envoie jamais `Finished`.
            if let Some(id) = self.win.browser.active_tab {
                if let Some(t) = self.win.browser.tabs.iter_mut().find(|t| t.id == id) {
                    t.is_loading = false;
                }
            }
            loading = false;
        }
        let load_step = self.win.load_tracker.step(
            loading,
            now,
            self.win.reduced_motion,
            self.win.ui.load_progress,
            self.win.ui.load_progress_alpha,
        );
        self.win.ui.load_progress = load_step.progress;
        self.win.ui.load_progress_alpha = load_step.alpha;
        self.win.dirty |= load_step.dirty;

        if self.win.dirty {
            self.win.window.request_redraw();
        }
        let busy = self.win.ui.omnibox_open || self.win.ui.find_open;
        let next_deadline = earliest_deadline([
            compact_tick.next_deadline,
            self.win.toast_until,
            self.win.hover_tooltip_deadline,
            load_step.next_deadline,
        ]);
        next_wakeup_delay(
            self.win.has_active_animations(),
            load_step.loading_active,
            busy,
            self.win.frame_interval(),
            next_deadline,
            now,
        )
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
            WindowEvent::Focused(true) => {
                self.win.refresh_accessibility_preferences();
                self.win.dirty = true;
            }
            WindowEvent::Focused(false) => {
                if self.win.resize_edge_hover {
                    self.end_resize_edge_hover();
                }
                self.win.dirty |= self.win.ui.cancel_press();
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
                self.win.cursor_in_window = pointer_in_window(PointerSignal::Moved);
                self.win.cursor = self.logical(position, &self.win.window);
                if !self.win.ui.hover_tooltip_visible && self.win.hover_tooltip_deadline.is_some() {
                    self.win.hover_tooltip_deadline = Some(Instant::now() + TOOLTIP_HOVER_DELAY);
                }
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
                self.win.cursor_in_window = pointer_in_window(PointerSignal::Left);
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
                self.on_left_release_main();
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Right,
                ..
            } => {
                self.win.title_bar_click = None;
                self.on_right_click(other_windows);
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let dy = scroll_delta(delta, self.win.window.scale_factor());
                if self.win.ui.onboarding.is_some() {
                    let area = self
                        .win
                        .last_frame
                        .as_ref()
                        .and_then(ScrollArea::onboarding);
                    self.scroll_area_by(area, -dy);
                    if self.win.dirty {
                        self.win.window.request_redraw();
                    }
                    return;
                }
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
                let Some(frame) = self.win.last_frame.as_ref() else {
                    return;
                };
                match wheel_target(frame, &self.win.browser, self.win.cursor) {
                    WheelTarget::Area(area) => self.scroll_area_by(area, -dy),
                    WheelTarget::InactivePane => self.scroll_split_reader(dy),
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
                self.win.cursor_in_window = pointer_in_window(PointerSignal::Moved);
                let scale = self
                    .win
                    .floating_overlay
                    .as_ref()
                    .map_or_else(|| self.win.window.scale_factor(), |f| f.scale);
                let l = position.to_logical::<f64>(scale);
                self.win.cursor = (l.x as f32, l.y as f32);
                if !self.win.ui.hover_tooltip_visible && self.win.hover_tooltip_deadline.is_some() {
                    self.win.hover_tooltip_deadline = Some(Instant::now() + TOOLTIP_HOVER_DELAY);
                }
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
                self.win.cursor_in_window = pointer_in_window(PointerSignal::Left);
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
                self.on_left_release_main();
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
        self.win.cursor_in_window = pointer_in_window(PointerSignal::Pressed);
        let previous_title_click = self.win.title_bar_click.take();
        self.win.clear_hover_tooltip();
        if confirm::absorbs_click(
            &self.win.ui,
            self.win.confirmation_opened_at,
            Instant::now(),
        ) {
            self.win.dirty |= self.win.ui.cancel_press();
            return;
        }
        self.win.ui.clear_focus();
        self.win.dirty = true;
        if self.shared.native_url_drag.is_some() {
            self.win.dirty |= self.win.ui.cancel_press();
            return;
        }
        if self.win.overlay.is_some() && self.win.wants_overlay() {
            let hit = self.hit_main();
            let switch_folder = matches!(hit, Some(UiAction::OpenBookmarkBarFolder { folder_id, .. })
                if self.win.ui.open_bookmark_folder.is_some_and(|(open, _)| open != folder_id));
            let switch_to_address =
                self.win.ui.omnibox_from_newtab && hit == Some(UiAction::OpenOmnibox);
            if !switch_folder && !switch_to_address {
                self.downgrade_control_focus_origin();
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
                self.win.ui.cancel_press();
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
                self.win.ui.cancel_press();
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
                self.win.ui.cancel_press();
                let Some(tab) = self.win.browser.active_tab_meta() else {
                    return;
                };
                DragKind::UrlBadge {
                    url: tab.url.clone(),
                    title: tab.title.clone(),
                }
            }
            Some(action @ UiAction::OpenBookmark { id, .. }) => {
                if let Some(preview) = self.bookmark_drag_preview(id) {
                    self.win.ui.cancel_press();
                    self.win.ui.bookmarks_search_focused = false;
                    self.win.ui.settings_search_focused = false;
                    imagine_platform::focus_chrome(&self.win.window);
                    DragKind::Bookmark {
                        preview,
                        tab: self.win.browser.active_tab,
                    }
                } else {
                    self.win.ui.begin_press(action);
                    self.win.dirty = true;
                    return;
                }
            }
            Some(UiAction::DragChromeOpacitySlider) => {
                self.win.ui.cancel_press();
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
            Some(action)
                if classify_press_action(&action, on_tab_bar, false, false)
                    == PressDisposition::Immediate =>
            {
                self.win.ui.cancel_press();
                self.dispatch(action);
                return;
            }
            Some(action) => {
                self.win.ui.begin_press(action);
                self.win.dirty = true;
                return;
            }
            None => {
                self.win.ui.cancel_press();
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

    fn on_left_release_main(&mut self) {
        self.finish_split_divider_drag();
        if self.win.dragging_opacity_slider.take().is_some() {
            self.save_settings();
            self.win.dirty = true;
        }
        let hit = release_hit(self.win.cursor_in_window, || self.left_press_action());
        self.on_left_release(hit);
    }

    fn on_left_release(&mut self, hit: Option<UiAction>) {
        let absorbed = confirm::absorbs_click(
            &self.win.ui,
            self.win.confirmation_opened_at,
            Instant::now(),
        );
        let (dirty, triggered) = handle_deferred_release(&mut self.win.ui, hit, absorbed);
        self.win.dirty |= dirty;
        if let Some(action) = triggered {
            self.dispatch(action);
        }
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
        self.win.clear_hover_tooltip();
        self.win.ui.clear_focus();
        self.win.dirty |= self.win.ui.cancel_press();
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
            self.schedule_focus_restore_if_idle();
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
                if !self.win.ui.hover_tooltip_visible && self.win.hover_tooltip_deadline.is_some() {
                    self.win.hover_tooltip_deadline = Some(Instant::now() + TOOLTIP_HOVER_DELAY);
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
                self.win.clear_hover_tooltip();
                self.win.ui.clear_focus();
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
                    self.win.dirty |= self.win.ui.cancel_press();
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
                    self.win.dirty |= self.win.ui.cancel_press();
                    // Second clic d'un double-clic : ni « Effacer » ni le voile ne le reçoivent.
                    return;
                } else if let Some(action) = hit {
                    if classify_press_action(&action, false, false, false)
                        == PressDisposition::Immediate
                    {
                        self.win.ui.cancel_press();
                        self.dispatch(action);
                    } else {
                        self.win.ui.begin_press(action);
                        self.win.dirty = true;
                    }
                } else {
                    // La surface fixe peut recevoir un clic dans sa marge transparente.
                    self.downgrade_control_focus_origin();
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
                let hit = if let (Some(o), Some(position)) =
                    (&self.win.overlay, self.win.last_overlay_pos)
                {
                    let pos: (f32, f32) = position.to_logical::<f32>(o.scale).into();
                    self.win.overlay_cursor = pos;
                    self.win
                        .last_frame
                        .as_ref()
                        .and_then(|f| f.hit_test_overlay(pos.0, pos.1))
                } else {
                    None
                };
                self.on_left_release(hit);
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
        let previous_hover = self.win.ui.hovered_action.clone();
        self.win.dirty |= update_hover(&mut self.win.ui, hover, over_parent_folder, over_main_menu);
        if previous_hover != self.win.ui.hovered_action {
            let now = Instant::now();
            self.win.clear_hover_tooltip();
            if let Some(next) = &self.win.ui.hovered_action {
                if action_tooltip_label(next).is_some()
                    && !self.win.has_transient_layer()
                    && self.win.ui.onboarding.is_none()
                    && self.win.ui.pressed_action.is_none()
                {
                    self.win.hover_tooltip_action = Some(next.clone());
                    self.win.hover_tooltip_deadline = Some(now + TOOLTIP_HOVER_DELAY);
                }
            }
        } else if self.win.has_transient_layer()
            || self.win.ui.onboarding.is_some()
            || self.win.ui.pressed_action.is_some()
        {
            self.win.clear_hover_tooltip();
        }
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
            self.win.ui.focused_action = None;
            self.schedule_focus_restore_if_idle();
        }
    }

    fn downgrade_control_focus_origin(&mut self) {
        if matches!(self.win.focus_origin, Some(FocusOrigin::Control { .. })) {
            self.win.focus_origin = self
                .shared
                .tabs
                .active_is_webview(&self.win.browser)
                .then_some(FocusOrigin::WebView);
        }
    }

    fn move_keyboard_focus(&mut self, shift: bool) {
        self.win.clear_hover_tooltip();
        self.win.ui.keyboard_focus_visible = true;
        if let Some(frame) = self.win.last_frame.as_ref() {
            let Some(next) = next_keyboard_focus(frame, &self.win.browser, &self.win.ui, shift)
            else {
                self.win.ui.focused_action = None;
                self.win.dirty = true;
                return;
            };
            if let Some((view, y)) = next.reveal {
                self.scroll_to(view, y);
            }
            self.apply_focused_action(next.action);
        } else if self.win.ui.form_open() {
            self.win.ui.move_form_focus(shift);
        }
        self.win.dirty = true;
    }

    fn apply_focused_action(&mut self, next: UiAction) {
        self.win.ui.bookmarks_search_focused = matches!(next, UiAction::FocusBookmarksSearch);
        self.win.ui.settings_search_focused = matches!(next, UiAction::FocusSettingsSearch);
        self.win.ui.history_search_focused = matches!(next, UiAction::FocusHistorySearch);
        match next {
            UiAction::FocusAddBookmarkField(f) => self.win.ui.add_bookmark_field = f.min(1),
            UiAction::FocusAddPasswordField(f) => self.win.ui.add_password_field = f.min(2),
            UiAction::FocusAddShortcutTitle => self.win.ui.add_shortcut_focus_url = false,
            UiAction::FocusAddShortcutUrl => self.win.ui.add_shortcut_focus_url = true,
            _ => {}
        }
        self.win.ui.focused_action = Some(next);
        self.win.focus_chrome_pending = true;
        imagine_platform::focus_chrome(&self.win.window);
        self.shared.tabs.invalidate_focus(self.win.window.id());
    }

    /// Rend le focus à son origine d'après `frame`, l'image construite sans la couche fermée :
    /// la précédente ne contient encore que les contrôles de cette couche.
    fn resolve_focus_restore(
        &mut self,
        frame: &FrameOutput,
        onboarding: bool,
        active_is_webview: bool,
    ) {
        if onboarding || self.win.has_transient_layer() {
            return;
        }
        let Some(origin) = self.win.pending_focus_restore.take() else {
            return;
        };
        // L'anneau de focus n'est pas encore dessiné dans `frame`.
        self.win.dirty = true;
        match decide_focus_restore(origin, Some(frame), &self.win.ui, active_is_webview) {
            FocusRestoreDecision::RestoreControl {
                action,
                keyboard_visible,
            } => {
                self.win.ui.bookmarks_search_focused =
                    matches!(action, UiAction::FocusBookmarksSearch);
                self.win.ui.settings_search_focused =
                    matches!(action, UiAction::FocusSettingsSearch);
                self.win.ui.history_search_focused = matches!(action, UiAction::FocusHistorySearch);
                self.win.ui.focused_action = Some(action);
                self.win.ui.keyboard_focus_visible = keyboard_visible;
                self.win.focus_chrome_pending = true;
                imagine_platform::focus_chrome(&self.win.window);
                self.shared.tabs.invalidate_focus(self.win.window.id());
            }
            FocusRestoreDecision::RestoreWebView => {
                self.win.ui.clear_focus();
                self.win.focus_chrome_pending = false;
                self.shared.tabs.invalidate_focus(self.win.window.id());
            }
            FocusRestoreDecision::NoOp => {
                self.win.ui.clear_focus();
            }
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
        if let Some(state) = self.win.ui.onboarding.clone() {
            if map_shortcut_event(event, self.win.modifiers) == Some(ShortcutCmd::Quit) {
                self.dispatch(UiAction::QuitApp);
                return;
            }
            if let Some(key) = scroll_key(&event.logical_key, self.win.modifiers) {
                self.scroll_by_key(key);
                return;
            }
            if let Some(nav) = onboarding_nav_key(event, self.win.modifiers) {
                self.win.ui.keyboard_focus_visible = true;
                if let Some(frame) = self.win.last_frame.as_ref() {
                    match handle_onboarding_key(
                        frame,
                        &state,
                        &self.win.browser,
                        &mut self.win.ui,
                        nav,
                    ) {
                        OnboardingKeyOutcome::Ignored => {}
                        OnboardingKeyOutcome::Updated => self.win.dirty = true,
                        OnboardingKeyOutcome::Trigger(action) => self.dispatch(action),
                        OnboardingKeyOutcome::Dismiss => self.dismiss_onboarding(),
                    }
                } else {
                    match nav {
                        OnboardingNavKey::Enter => self.dispatch(state.step.primary_action()),
                        OnboardingNavKey::Escape => self.dismiss_onboarding(),
                        _ => {}
                    }
                }
            }
            return;
        }
        if self.handle_confirmation_key(event) || self.handle_context_menu_nav(event) {
            self.win.ui.keyboard_focus_visible = true;
            return;
        }
        let tab_only = (self.win.modifiers & !ModifiersState::SHIFT).is_empty()
            && matches!(event.logical_key, Key::Named(NamedKey::Tab));
        if tab_only {
            self.win.ui.keyboard_focus_visible = true;
            if !main_menu_keyboard_active(&self.win.ui)
                && (!self.win.ui.omnibox_open || self.win.ui.form_open())
            {
                self.move_keyboard_focus(self.win.modifiers.shift_key());
                return;
            }
        }
        let editing = self.win.ui.omnibox_open || self.win.ui.active_text_field().is_some();
        if !editing && page_receives_scroll_keys(&self.win.ui) {
            if let Some(key) = scroll_key(&event.logical_key, self.win.modifiers) {
                if self.scroll_by_key(key) {
                    return;
                }
            }
        }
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
                if ok {
                    self.show_success_toast("Adresse copiée");
                } else {
                    self.show_error_toast("Copie indisponible");
                }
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
        if !editing && self.win.ui.keyboard_focus_visible {
            if let Some(focused) = self.win.ui.focused_action.clone() {
                if focused == UiAction::DragChromeOpacitySlider && self.win.modifiers.is_empty() {
                    match event.logical_key {
                        Key::Named(NamedKey::ArrowLeft) => {
                            let next = self.win.browser.settings.chrome_opacity.saturating_sub(5);
                            self.dispatch(UiAction::SetChromeOpacity(next));
                            return;
                        }
                        Key::Named(NamedKey::ArrowRight) => {
                            let next = self.win.browser.settings.chrome_opacity.saturating_add(5);
                            self.dispatch(UiAction::SetChromeOpacity(next));
                            return;
                        }
                        _ => {}
                    }
                }
                let activate_key = matches!(
                    event.logical_key,
                    Key::Named(NamedKey::Enter | NamedKey::Space)
                ) || matches!(&event.logical_key, Key::Character(s) if s == " ");
                if activate_key
                    && !event.repeat
                    && (self.win.modifiers & !ModifiersState::SHIFT).is_empty()
                    && !focused.is_text_input()
                {
                    self.dispatch(focused);
                    return;
                }
            }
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
            MenuKeyOutcome::CloseMenu => {
                self.win.close_popups();
                self.win.ui.focused_action = None;
                self.schedule_focus_restore_if_idle();
            }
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
            EditCmd::Complete => self.move_keyboard_focus(self.win.modifiers.shift_key()),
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
            if ok {
                self.show_success_toast(message);
            } else {
                self.show_error_toast("Copie indisponible");
            }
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
                    self.schedule_focus_restore_if_idle();
                } else if self.win.ui.bookmark_popover.is_some() {
                    self.win.ui.focused_action = None;
                    self.win.close_popups();
                    self.schedule_focus_restore_if_idle();
                } else if self.win.ui.add_bookmark_modal_open {
                    self.dispatch(UiAction::CancelAddBookmarkModal);
                } else if self.win.ui.new_folder_modal_open {
                    self.dispatch(UiAction::CancelNewFolderModal);
                } else if self.win.ui.add_password_open {
                    self.win.ui.close_add_password();
                    self.win.ui.focused_action = None;
                    self.schedule_focus_restore_if_idle();
                } else if self.win.ui.add_shortcut_open {
                    self.win.ui.close_add_shortcut();
                    self.win.ui.focused_action = None;
                    self.schedule_focus_restore_if_idle();
                } else if self.win.ui.extension_pending.is_some()
                    || self.win.ui.webextension_pending.is_some()
                    || self.win.ui.extension_pending_catalog.is_some()
                {
                    self.dispatch(UiAction::CancelExtensionInstall);
                } else if self.win.ui.extension_pending_remove.is_some() {
                    self.dispatch(UiAction::CancelRemoveExtension);
                } else if self.win.ui.omnibox_open {
                    self.win.ui.close_omnibox();
                    self.win.ui.focused_action = None;
                    self.schedule_focus_restore_if_idle();
                } else if self.win.ui.find_open {
                    self.dispatch(UiAction::CloseFindInPage);
                } else if self.win.ui.pending_password.is_some() {
                    self.win.ui.pending_password = None;
                } else if main_menu_keyboard_active(&self.win.ui) {
                    self.handle_menu_nav(MenuNavKey::Escape);
                } else if self.win.wants_overlay() {
                    self.win.ui.focused_action = None;
                    self.win.close_popups();
                    self.schedule_focus_restore_if_idle();
                } else if self.win.ui.move_bookmarks_menu_open {
                    self.win.ui.move_bookmarks_menu_open = false;
                    self.schedule_focus_restore_if_idle();
                } else if let Some(search) = self.win.ui.active_text_field() {
                    // Il ne reste ici que la recherche d'une page : Échap l'efface et la quitte.
                    search.clear();
                    self.win.ui.settings_search_focused = false;
                    self.win.ui.bookmarks_search_focused = false;
                    self.win.ui.history_search_focused = false;
                    self.win.ui.clear_focus();
                    self.win.ui.page_scroll_y = 0.0;
                    self.refresh_page_data();
                } else if self.win.ui.customize_open {
                    self.dispatch(UiAction::CloseCustomize);
                } else if self.win.ui.focused_action.is_some() || self.win.ui.keyboard_focus_visible
                {
                    self.win.ui.clear_focus();
                    self.win.clear_hover_tooltip();
                    self.win.focus_origin = None;
                    self.win.pending_focus_restore = None;
                    if self.shared.tabs.active_is_webview(&self.win.browser) {
                        self.win.focus_chrome_pending = false;
                        self.shared.tabs.invalidate_focus(self.win.window.id());
                    }
                } else if self.win.tabs_reveal_mode()
                    && self.win.ui.compact_tabs_revealed
                    && !self.win.tabs_reveal_pinned()
                {
                    let overlay_open = self.win.tabs_reveal_overlay_open();
                    self.win.compact.hide_tabs_immediately(
                        &mut self.win.ui,
                        overlay_open,
                        Instant::now(),
                        self.win.reduced_motion,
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
            self.win.ui.clear_focus();
            self.win.focus_origin = None;
            self.win.pending_focus_restore = None;
            self.win.clear_hover_tooltip();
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
                self.win.ui.load_progress = 0.0;
                self.win.ui.load_progress_alpha = 1.0;
                self.win.load_tracker.start(Instant::now());
            } else {
                self.win.ui.load_progress = 0.0;
                self.win.ui.load_progress_alpha = 1.0;
                self.win.load_tracker.reset();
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
            self.win.ui.clear_focus();
            self.win.focus_origin = None;
            self.win.pending_focus_restore = None;
            self.win.clear_hover_tooltip();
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
        let had_transient_layer = self.win.has_transient_layer();
        if action != UiAction::NoOp {
            self.win.ui.field_all_selected = false;
            self.win.ui.dialog_confirm_focused = false;
        }
        if !had_transient_layer
            && self.win.ui.onboarding.is_none()
            && action_opens_transient_layer(&action, &self.win.ui)
        {
            self.win.capture_focus_origin();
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
                    | UiAction::FocusBookmarkPopoverTitle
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
        if self.win.has_transient_layer() {
            self.win.clear_hover_tooltip();
        } else if had_transient_layer {
            self.win.ui.focused_action = None;
            self.schedule_focus_restore_if_idle();
        }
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
            UiAction::ToggleExtension(id) => {
                let was = self
                    .win
                    .ui
                    .extensions
                    .iter()
                    .find(|e| e.manifest.id == id)
                    .map(|e| e.enabled)
                    .or_else(|| {
                        self.win
                            .ui
                            .webextensions
                            .iter()
                            .find(|e| e.id == id)
                            .map(|e| e.enabled)
                    });
                let tag = UiAction::ToggleExtension(id.clone()).anim_tag();
                self.extension_action(ExtensionAction::Toggle(id.clone()));
                let now_on = self
                    .win
                    .ui
                    .extensions
                    .iter()
                    .find(|e| e.manifest.id == id)
                    .map(|e| e.enabled)
                    .or_else(|| {
                        self.win
                            .ui
                            .webextensions
                            .iter()
                            .find(|e| e.id == id)
                            .map(|e| e.enabled)
                    });
                if let (Some(prev_on), Some(next_on)) = (was, now_on) {
                    if prev_on != next_on {
                        let from = self
                            .win
                            .motion
                            .value_or(AnimKey::Toggle(tag), if prev_on { 1.0 } else { 0.0 });
                        self.win.motion.start_ease_in_out(
                            AnimKey::Toggle(tag),
                            from,
                            if next_on { 1.0 } else { 0.0 },
                            MotionDuration::FAST,
                            Instant::now(),
                            self.win.reduced_motion,
                        );
                        self.win.motion.sync_snapshot(&mut self.win.ui.motion);
                    }
                }
            }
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
            UiAction::OpenAddShortcut => {
                self.win.ui.open_add_shortcut();
                self.win.ui.focused_action = self
                    .win
                    .ui
                    .keyboard_focus_visible
                    .then_some(UiAction::FocusAddShortcutTitle);
            }
            UiAction::SubmitAddShortcut => {
                let (t, u) = (
                    self.win.ui.add_shortcut_title.clone(),
                    self.win.ui.add_shortcut_url.clone(),
                );
                if self.win.browser.add_shortcut(&t, &u).is_some() {
                    self.save_shortcuts();
                    self.win.ui.close_add_shortcut();
                    self.show_success_toast("Raccourci ajouté");
                } else {
                    let valid = matches!(classify_input(&u), InputIntent::DirectUrl(_));
                    self.show_warning_toast(if valid {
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
                    self.show_success_toast("Raccourci supprimé");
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
                self.win.ui.load_progress_alpha = 1.0;
                self.win.load_tracker.reset();
            }
            UiAction::StartWindowDrag => {
                let _ = self.win.window.drag_window();
            }
            UiAction::OpenBookmarkPopover => {
                if self.win.ui.bookmark_popover.is_some() {
                    self.save_bookmark_popover();
                } else {
                    self.open_bookmark_popover(now);
                    if self.win.ui.bookmark_popover.is_some() && self.win.ui.keyboard_focus_visible
                    {
                        self.win.ui.focused_action = Some(UiAction::FocusBookmarkPopoverTitle);
                    }
                }
            }
            UiAction::ToggleBookmark => {
                if self.win.active_bookmarked {
                    if let Some(tab) = self.win.browser.active_tab_meta() {
                        let result = self.shared.storage.remove_bookmark_by_url(&tab.url);
                        if self.bookmark_result(result) {
                            self.show_success_toast("Favori supprimé");
                        }
                    }
                } else {
                    self.open_bookmark_popover(now);
                    if self.win.ui.bookmark_popover.is_some() && self.win.ui.keyboard_focus_visible
                    {
                        self.win.ui.focused_action = Some(UiAction::FocusBookmarkPopoverTitle);
                    }
                }
            }
            UiAction::OpenEditBookmarkPopover(id) => {
                self.open_edit_bookmark_popover(id);
                if self.win.ui.bookmark_popover.is_some() && self.win.ui.keyboard_focus_visible {
                    self.win.ui.focused_action = Some(UiAction::FocusBookmarkPopoverTitle);
                }
            }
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
                    self.show_success_toast("Favori supprimé");
                }
            }
            UiAction::DeleteHistoryEntry(id) => {
                match self.shared.storage.delete_history_entry(id) {
                    Ok(deleted) => self.shared.history_changed |= deleted,
                    Err(e) => {
                        tracing::warn!("suppression d’une entrée d’historique : {e}");
                        self.show_error_toast("Impossible de modifier l’historique");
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
                self.schedule_focus_restore_if_idle();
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
                            self.show_success_toast("Mot de passe enregistré");
                        }
                        Err(e) => {
                            tracing::warn!("enregistrement du mot de passe : {e}");
                            self.show_error_toast("Impossible d’enregistrer le mot de passe");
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
                if ok {
                    self.show_success_toast("Mot de passe copié");
                } else {
                    self.show_error_toast("Copie indisponible");
                }
            }
            UiAction::OpenAddPassword => {
                let origin = self
                    .win
                    .browser
                    .active_tab_meta()
                    .map(|t| origin_of(&t.url))
                    .unwrap_or_default();
                self.win.ui.open_add_password(&origin);
                self.win.ui.focused_action = self
                    .win
                    .ui
                    .keyboard_focus_visible
                    .then_some(UiAction::FocusAddPasswordField(0));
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
                        self.show_success_toast("Mot de passe enregistré");
                    }
                    Err(e) => {
                        tracing::warn!("ajout du mot de passe : {e}");
                        self.win.ui.add_password_secret = secret;
                        self.show_warning_toast("Site, identifiant et mot de passe requis");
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
                    self.win.ui.focused_action = self
                        .win
                        .ui
                        .keyboard_focus_visible
                        .then_some(UiAction::OpenFindInPage);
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
                if ok {
                    self.show_success_toast("Copié");
                } else {
                    self.show_error_toast("Copie indisponible");
                }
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
                    self.show_warning_toast("Presse-papiers vide");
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
                    None => self.show_warning_toast("Presse-papiers vide"),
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
                    None => self.show_warning_toast("Navigateur introuvable"),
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
                    self.show_error_toast("Impossible d’ouvrir l’assistant de bienvenue");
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
            UiAction::OnboardingDismiss => self.dismiss_onboarding(),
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
                    self.show_warning_toast(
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
                        self.show_success_toast("Raccourci ajouté à la page Nouvel onglet");
                    } else {
                        self.show_warning_toast("Ce raccourci existe déjà");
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
                self.win.ui.focused_action = self
                    .win
                    .ui
                    .keyboard_focus_visible
                    .then_some(UiAction::FocusAddBookmarkField(0));
            }
            UiAction::CancelAddBookmarkModal => self.win.ui.add_bookmark_modal_open = false,
            UiAction::FocusAddBookmarkField(field) => self.win.ui.add_bookmark_field = field.min(1),
            UiAction::SubmitAddBookmarkModal => self.submit_add_bookmark(now),
            UiAction::OpenNewFolderModal => {
                self.win.ui.new_folder_modal_open = true;
                self.win.ui.new_folder_name.clear();
                self.win.ui.focused_action = self
                    .win
                    .ui
                    .keyboard_focus_visible
                    .then_some(UiAction::FocusNewFolderField);
            }
            UiAction::CancelNewFolderModal => self.win.ui.new_folder_modal_open = false,
            UiAction::SubmitNewFolderModal => self.submit_new_folder(now),
            UiAction::FocusBookmarkPopoverTitle | UiAction::FocusNewFolderField => {}
            UiAction::OpenDownload(id) => {
                if let Some(path) = self
                    .shared
                    .downloads
                    .iter()
                    .find(|d| d.id == id && d.status == DownloadStatus::Completed)
                    .map(|d| d.path.clone())
                {
                    if let Err(e) = imagine_platform::open_file(&path) {
                        tracing::warn!("ouverture du téléchargement : {e}");
                        self.show_error_toast("Fichier introuvable ou impossible à ouvrir");
                    }
                }
            }
            UiAction::OpenDownloadFolder(id) => {
                if let Some(path) = self
                    .shared
                    .downloads
                    .iter()
                    .find(|d| d.id == id)
                    .map(|d| d.path.clone())
                {
                    if let Err(e) = imagine_platform::reveal_in_folder(&path) {
                        tracing::warn!("affichage du fichier dans le dossier : {e}");
                        self.show_error_toast("Impossible d’afficher le fichier dans le dossier");
                    }
                }
            }
            UiAction::RetryDownload(id) => {
                let url = self
                    .shared
                    .downloads
                    .iter()
                    .find(|d| {
                        d.id == id
                            && matches!(
                                d.status,
                                DownloadStatus::Failed(_) | DownloadStatus::Cancelled
                            )
                            && (d.url.starts_with("https://") || d.url.starts_with("http://"))
                    })
                    .map(|d| d.url.clone());
                if let Some(url) = url {
                    self.open_url_in_new_tab(&url, now);
                    self.show_toast("Nouvelle tentative de téléchargement");
                }
            }
            UiAction::RemoveDownload(id) => {
                self.shared.downloads.retain(|d| d.id != id);
                if self.win.ui.focused_action == Some(UiAction::RemoveDownload(id)) {
                    self.win.ui.focused_action = None;
                }
            }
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
                    self.win.reduced_motion,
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
            self.show_success_toast("Identifiants remplis");
        }
    }

    // ---------- Import & Trousseau ----------

    /// Mémorise le rapport, rafraîchit les compteurs et affiche un toast récapitulatif.
    fn finish_import(&mut self, rep: ImportReport) {
        self.shared.imported_cookies_count = self.shared.storage.count_imported_cookies();
        let total = rep.history_imported + rep.bookmarks_imported + rep.passwords_imported;
        let msg = format!(
            "Import {} : {}, {}, {}",
            rep.source_label,
            counted(
                rep.history_imported,
                "page d’historique",
                "pages d’historique"
            ),
            counted(rep.bookmarks_imported, "favori", "favoris"),
            counted(rep.passwords_imported, "mot de passe", "mots de passe"),
        );
        if total > 0 {
            self.show_success_toast(msg);
        } else {
            self.show_toast(msg);
        }
        self.shared.last_import_report = Some(rep);
    }

    fn read_picked_file(&mut self, title: &str, exts: &[&str]) -> Option<String> {
        match pick_import_file(title, exts) {
            Ok(contents) => contents,
            Err(e) => {
                tracing::warn!("lecture du fichier d’import : {e}");
                self.show_error_toast("Lecture du fichier impossible");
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
                let msg = counted(n, "mot de passe importé", "mots de passe importés");
                if n > 0 {
                    self.show_success_toast(msg);
                } else {
                    self.show_toast(msg);
                }
            }
            Err(e) => {
                tracing::warn!("import CSV : {e}");
                self.show_error_toast("CSV invalide : import impossible");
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
                let msg = counted(n, "cookie importé", "cookies importés");
                if n > 0 {
                    self.show_success_toast(msg);
                } else {
                    self.show_toast(msg);
                }
            }
            Err(e) => {
                tracing::warn!("import cookies : {e}");
                self.show_error_toast("Fichier de cookies invalide");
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
            self.show_warning_toast("Ouvrez d’abord un site Web");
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
                self.show_success_toast(format!("Rempli depuis {name}"));
            }
            Ok(_) => self.show_warning_toast(format!("Aucun identifiant trouvé dans {name}")),
            Err(e) => {
                tracing::warn!("{name} : {e}");
                self.show_error_toast(format!("{name} indisponible"));
            }
        }
    }

    fn import_from_os_keychain(&mut self, now: u64) {
        let name = imagine_platform::os_vault_name();
        match imagine_platform::os_vault_list_all() {
            Ok(list) if list.is_empty() => {
                self.show_warning_toast(
                    "Utilisez « Clé » sur un site ou l’import CSV Apple Passwords",
                );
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
                let msg = format!(
                    "{} depuis {name}",
                    counted(n, "mot de passe importé", "mots de passe importés")
                );
                if n > 0 {
                    self.show_success_toast(msg);
                } else {
                    self.show_toast(msg);
                }
            }
            Err(e) => {
                tracing::warn!("{name} : {e}");
                self.show_error_toast(format!("{name} indisponible"));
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
        let tooltip_active = (self.win.ui.hover_tooltip_visible
            && self
                .win
                .ui
                .hovered_action
                .as_ref()
                .is_some_and(|a| action_tooltip_label(a).is_some()))
            || (self.win.ui.keyboard_focus_visible
                && self
                    .win
                    .ui
                    .focused_action
                    .as_ref()
                    .is_some_and(|a| action_tooltip_label(a).is_some()));
        let passive_overlay = !onboarding
            && !self.win.ui.content_fullscreen
            && (self.win.ui.toast.is_some() || tooltip_active);
        let overlay_requested = wants_overlay || drag_overlay || passive_overlay;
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
                self.win.reduced_motion,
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
        let reduce_motion = self.win.reduced_motion;
        let now = Instant::now();
        self.win.observe_motion_transitions(now);
        self.win.step_motion(now);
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
        self.resolve_focus_restore(&out, onboarding, active_is_webview);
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
        // En repli inline, la WebView native couvrirait les menus. Un toast ou une infobulle passive
        // ne doit jamais masquer une WebView.
        let hide = (wants_overlay || drag_overlay)
            && (visible_has_webview || pip_target.is_some())
            && inline;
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
            let chrome_holds_focus = self.win.chrome_holds_focus();
            self.created_webview = self.shared.tabs.sync_visible(
                &mut self.win.browser,
                &self.win.window,
                panes,
                active,
                pip_target,
                detached_pip,
                hide,
                chrome_holds_focus,
                self.win.is_private,
            );
        }
        // `set_bounds` sur la WebView peut lui redonner le focus : on le reprend après coup.
        if self.win.focus_chrome_pending {
            self.win.focus_chrome_pending = false;
            if self.win.chrome_holds_focus() || !active_is_webview {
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
        // L'image dessine déjà un défilement borné : seules les valeurs mémorisées sont à corriger,
        // après un redimensionnement ou un filtrage.
        for (view, y) in scroll_corrections(&out, &self.win.browser, &self.win.ui) {
            match (view, self.win.browser.active_tab) {
                (ScrollView::Reader, Some(tab)) => self.store_reader_scroll(tab, y),
                _ => _ = set_scroll_offset(&mut self.win.ui, view, y),
            }
        }
        // Seule la géométrie interactive est relue. Libère aussi la capacité des listes.
        out.main_list = Default::default();
        out.overlay_list = None;
        out.floating_list = None;
        self.win.frame_tab = self.win.browser.active_tab;
        self.win.tab_drop_content = out.tab_drop_content;
        self.win.last_frame = Some(out);
        if self.win.has_active_animations() {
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
            if let Some(passthrough) =
                passthrough_change(o.pointer_passthrough, pointer_passthrough)
            {
                apply_overlay_pointer_passthrough(&o.window, passthrough);
                o.pointer_passthrough = passthrough;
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
        // Une fenêtre neuve capte la souris : une infobulle ou un aperçu de dépôt avalerait
        // sinon le clic destiné au contrôle qu'il recouvre.
        if let Some(passthrough) = passthrough_change(false, pointer_passthrough) {
            apply_overlay_pointer_passthrough(&win, passthrough);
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

/// Changement à appliquer pour qu'un overlay passif laisse passer la souris, sur toute plateforme.
fn passthrough_change(applied: bool, wanted: bool) -> Option<bool> {
    (applied != wanted).then_some(wanted)
}

fn apply_overlay_pointer_passthrough(window: &Window, passthrough: bool) {
    // winit ajouterait `WS_EX_LAYERED`, incompatible avec la surface DirectComposition.
    #[cfg(target_os = "windows")]
    imagine_platform::set_overlay_click_through(window, passthrough);
    #[cfg(not(target_os = "windows"))]
    let _ = window.set_cursor_hittest(!passthrough);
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
        self.dirty |=
            self.compact
                .on_activity(&mut self.ui, pinned, overlay_open, now, self.reduced_motion);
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
        let reduce_motion = self.reduced_motion;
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
            let animate = compact_active && !self.reduced_motion;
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
        let reduce_motion = self.reduced_motion;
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

    fn refresh_accessibility_preferences(&mut self) -> bool {
        let motion = prefers_reduced_motion();
        let transparency = prefers_reduced_transparency();
        let changed = self.reduced_motion != motion || self.ui.reduce_transparency != transparency;
        self.reduced_motion = motion;
        self.ui.reduce_transparency = transparency;
        changed
    }

    fn observe_motion_transitions(&mut self, now: Instant) {
        let next = MotionChannels::from_state(&self.browser, &self.ui);
        let prev = self.motion_channels;
        if next.menu_state != prev.menu_state {
            if next.menu_state.is_some() {
                self.motion.start(
                    AnimKey::MainMenu,
                    0.0,
                    1.0,
                    MotionDuration::FAST,
                    now,
                    self.reduced_motion,
                );
            } else {
                self.motion.cancel(AnimKey::MainMenu);
            }
        }
        if next.omnibox_open != prev.omnibox_open {
            if next.omnibox_open {
                self.motion.start(
                    AnimKey::Omnibox,
                    0.0,
                    1.0,
                    MotionDuration::FAST,
                    now,
                    self.reduced_motion,
                );
            } else {
                self.motion.cancel(AnimKey::Omnibox);
            }
        }
        if next.dialog_open != prev.dialog_open {
            if next.dialog_open {
                self.motion.start(
                    AnimKey::Dialog,
                    0.0,
                    1.0,
                    MotionDuration::NORMAL,
                    now,
                    self.reduced_motion,
                );
            } else {
                self.motion.cancel(AnimKey::Dialog);
            }
        }
        if next.toast_open != prev.toast_open && !next.toast_open {
            self.motion.cancel(AnimKey::Toast);
        } else if next.toast_open && !prev.toast_open {
            self.motion.start(
                AnimKey::Toast,
                0.0,
                1.0,
                MotionDuration::FAST,
                now,
                self.reduced_motion,
            );
        }
        if next.find_open != prev.find_open {
            if next.find_open {
                self.motion.start(
                    AnimKey::FindBar,
                    0.0,
                    1.0,
                    MotionDuration::FAST,
                    now,
                    self.reduced_motion,
                );
            } else {
                self.motion.cancel(AnimKey::FindBar);
            }
        }
        if next.password_bar_open != prev.password_bar_open {
            if next.password_bar_open {
                self.motion.start(
                    AnimKey::PasswordBar,
                    0.0,
                    1.0,
                    MotionDuration::FAST,
                    now,
                    self.reduced_motion,
                );
            } else {
                self.motion.cancel(AnimKey::PasswordBar);
            }
        }
        if next.active_tab != prev.active_tab && prev.active_tab.is_some() {
            self.motion.start_ease_in_out(
                AnimKey::TabIndicator,
                0.0,
                1.0,
                MotionDuration::NORMAL,
                now,
                self.reduced_motion,
            );
        }
        if next.active_page != prev.active_page && prev.active_page.is_some() {
            self.motion.start(
                AnimKey::PageTransition,
                0.0,
                1.0,
                MotionDuration::FAST,
                now,
                self.reduced_motion,
            );
        }
        if next.toggle_bits != prev.toggle_bits {
            for (bit, (on, action)) in toggle_states(&self.browser).into_iter().enumerate() {
                let mask = 1_u16 << bit;
                if (next.toggle_bits & mask) != (prev.toggle_bits & mask) {
                    let tag = action.anim_tag();
                    let from = self
                        .motion
                        .value_or(AnimKey::Toggle(tag), if on { 0.0 } else { 1.0 });
                    self.motion.start_ease_in_out(
                        AnimKey::Toggle(tag),
                        from,
                        if on { 1.0 } else { 0.0 },
                        MotionDuration::FAST,
                        now,
                        self.reduced_motion,
                    );
                }
            }
        }
        self.motion_channels = next;
        self.motion.sync_snapshot(&mut self.ui.motion);
    }

    fn step_motion(&mut self, now: Instant) -> bool {
        let dirty = self.motion.step(now, self.reduced_motion);
        self.motion.sync_snapshot(&mut self.ui.motion);
        dirty
    }

    fn has_active_animations(&self) -> bool {
        self.bookmark_animation_active()
            || self.compact.is_animating()
            || self.split_anim.is_animating()
            || self.motion.is_animating()
            || self.pip_drag.is_some()
            || self.load_tracker.is_fading(self.reduced_motion)
    }

    pub(super) fn has_transient_layer(&self) -> bool {
        self.ui.menu_open
            || self.ui.context_menu.is_some()
            || self.ui.pending_confirmation.is_some()
            || self.ui.omnibox_open
            || self.ui.find_open
            || self.ui.bookmark_popover.is_some()
            || self.ui.open_bookmark_folder.is_some()
            || self.ui.add_bookmark_modal_open
            || self.ui.new_folder_modal_open
            || self.ui.add_password_open
            || self.ui.add_shortcut_open
            || self.ui.extension_pending.is_some()
            || self.ui.extension_pending_catalog.is_some()
            || self.ui.webextension_pending.is_some()
            || self.ui.extension_pending_remove.is_some()
            || self.ui.password_picker_open
            || self.ui.split_popover_open
            || self.ui.split_pane_menu.is_some()
            || self.ui.customize_open
    }

    pub(super) fn chrome_holds_focus(&self) -> bool {
        self.focus_chrome_pending
            || self.ui.onboarding.is_some()
            || self.has_transient_layer()
            || self.ui.settings_search_focused
            || self.ui.bookmarks_search_focused
            || self.ui.history_search_focused
            || (self.ui.keyboard_focus_visible && self.ui.focused_action.is_some())
    }

    pub(super) fn capture_focus_origin(&mut self) {
        if self.focus_origin.is_some() {
            return;
        }
        if let Some(action) = self.ui.focused_action.clone() {
            self.focus_origin = Some(FocusOrigin::Control {
                action,
                keyboard_visible: self.ui.keyboard_focus_visible,
            });
        } else if self
            .browser
            .active_tab_meta()
            .is_some_and(|t| t.engine == EngineKind::WebView)
        {
            self.focus_origin = Some(FocusOrigin::WebView);
        }
    }

    fn tooltip_hover_still_valid(&self) -> bool {
        let Some(hovered) = &self.ui.hovered_action else {
            return false;
        };
        if self.hover_tooltip_action.as_ref() != Some(hovered) {
            return false;
        }
        !self.has_transient_layer()
            && self.ui.onboarding.is_none()
            && self.ui.pressed_action.is_none()
            && action_tooltip_label(hovered).is_some()
    }

    fn clear_hover_tooltip(&mut self) {
        self.hover_tooltip_deadline = None;
        self.hover_tooltip_action = None;
        if self.ui.hover_tooltip_visible {
            self.ui.hover_tooltip_visible = false;
            self.dirty = true;
        }
    }

    fn bookmark_animation_active(&self) -> bool {
        bookmark_offsets_pending(&self.ui.bookmark_anim_offsets, &self.bookmark_anim_targets)
    }

    fn tick_bookmark_animation(&mut self) -> bool {
        if !self.bookmark_animation_active() {
            self.bookmark_anim_tick = None;
            if self.ui.bookmark_drag.is_none() {
                self.ui.bookmark_anim_surface = None;
            }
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
        if !self.reduced_motion && (elapsed.is_zero() || elapsed < interval) {
            return false;
        }
        *last = now;
        drag::advance_bookmark_offsets(
            &mut self.ui.bookmark_anim_offsets,
            &self.bookmark_anim_targets,
            elapsed.as_secs_f32(),
            self.reduced_motion,
        );
        true
    }

    fn cancel_bookmark_drag(&mut self) {
        if self.ui.bookmark_drag.take().is_some() {
            self.bookmark_anim_targets.clear();
            if self.reduced_motion {
                self.ui.bookmark_anim_offsets.clear();
                self.ui.bookmark_anim_surface = None;
                self.bookmark_anim_tick = None;
            }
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
        ui_wants_overlay(&self.ui)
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
        self.dirty |= self.ui.cancel_press();
        self.clear_hover_tooltip();
        if self.wants_overlay() {
            self.ui.close_omnibox();
            self.ui.close_all_menus();
            self.ui.hovered_action = None;
            self.ui.focused_action = None;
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

    #[test]
    fn animations_converge_to_tick_idle_when_settled_or_reduced() {
        let now = Instant::now();
        let frame = Duration::from_millis(16);
        let mut motion = MotionEngine::default();
        let mut split = SplitAnimator::default();
        let mut compact = CompactController::new(now);
        let mut ui = UiState::default();

        assert_eq!(
            next_wakeup_delay(false, false, false, frame, None, now),
            TICK_IDLE
        );

        motion.start(
            AnimKey::MainMenu,
            0.0,
            1.0,
            MotionDuration::FAST,
            now,
            false,
        );
        assert!(motion.is_animating());
        assert_eq!(
            next_wakeup_delay(motion.is_animating(), false, false, frame, None, now),
            frame
        );
        motion.step(now + MotionDuration::FAST, false);
        assert!(!motion.is_animating());
        assert_eq!(
            next_wakeup_delay(motion.is_animating(), false, false, frame, None, now),
            TICK_IDLE
        );

        let a = Rect {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 100.0,
        };
        let b = Rect {
            x: 50.0,
            y: 0.0,
            width: 50.0,
            height: 100.0,
        };
        split.start(&[(TabId(1), a)], &[(TabId(1), b)], None, now, false);
        assert!(split.is_animating());
        split.step(&mut ui, now + MotionDuration::NORMAL, false);
        assert!(!split.is_animating());

        compact.on_layout_changed(&mut ui, true, true, false, now, false);
        assert!(compact.is_animating());
        compact.tick(
            &mut ui,
            true,
            true,
            false,
            &[],
            now + crate::compact::ANIM_DURATION,
            false,
        );
        assert!(!compact.is_animating());
        let mut offsets = HashMap::new();
        let targets = HashMap::from([(1_i64, (40.0, 0.0))]);
        assert!(bookmark_offsets_pending(&offsets, &targets));
        drag::advance_bookmark_offsets(&mut offsets, &targets, 0.016, true);
        assert!(!bookmark_offsets_pending(&offsets, &targets));
        assert_eq!(
            next_wakeup_delay(
                motion.is_animating()
                    || split.is_animating()
                    || compact.is_animating()
                    || bookmark_offsets_pending(&offsets, &targets),
                false,
                false,
                frame,
                None,
                now,
            ),
            TICK_IDLE
        );
    }

    #[test]
    fn click_on_release_triggers_same_action_cancels_outside_and_preserves_drags() {
        for drag_action in [
            UiAction::StartWindowDrag,
            UiAction::StartSplitDividerDrag(0),
            UiAction::DragChromeOpacitySlider,
            UiAction::DragCurrentUrl,
        ] {
            assert_eq!(
                classify_press_action(&drag_action, false, false, false),
                PressDisposition::Immediate
            );
        }
        assert_eq!(
            classify_press_action(&UiAction::ActivateTab(TabId(1)), true, true, false),
            PressDisposition::Immediate
        );
        assert_eq!(
            classify_press_action(
                &UiAction::OpenBookmark {
                    id: 1,
                    url: "https://exemple.fr".into(),
                },
                false,
                false,
                true,
            ),
            PressDisposition::Immediate
        );
        assert_eq!(
            classify_press_action(&UiAction::Reload, false, false, false),
            PressDisposition::Deferred
        );

        let mut ui = UiState::default();
        ui.begin_press(UiAction::Reload);
        assert_eq!(
            handle_deferred_release(&mut ui, Some(UiAction::Reload), false),
            (true, Some(UiAction::Reload))
        );
        assert_eq!(ui.pressed_action, None);

        ui.begin_press(UiAction::Reload);
        assert_eq!(
            handle_deferred_release(&mut ui, Some(UiAction::GoBack), false),
            (true, None)
        );
        assert_eq!(ui.pressed_action, None);

        ui.begin_press(UiAction::Reload);
        assert_eq!(handle_deferred_release(&mut ui, None, false), (true, None));
        assert_eq!(ui.pressed_action, None);

        // La garde anti-double-clic de 500 ms annule l'action au relâchement.
        ui.begin_press(UiAction::ConfirmPendingAction);
        assert_eq!(
            handle_deferred_release(&mut ui, Some(UiAction::ConfirmPendingAction), true),
            (true, None)
        );
        assert_eq!(ui.pressed_action, None);
    }

    #[test]
    fn wakeup_delay_aligns_on_toast_and_tooltip_deadlines_without_active_polling() {
        let now = Instant::now();
        let frame = Duration::from_millis(16);

        // Toast Info/Success (2,4 s) et Warning/Error (4,0 s) sans scrutation continue à 100 ms.
        let toast_info_until = Some(now + TOAST_INFO_DURATION);
        let toast_err_until = Some(now + TOAST_ALERT_DURATION);
        assert_eq!(TOAST_INFO_DURATION, Duration::from_millis(2400));
        assert_eq!(TOAST_ALERT_DURATION, Duration::from_millis(4000));
        assert_eq!(
            next_wakeup_delay(false, false, false, frame, toast_info_until, now),
            TICK_IDLE
        );
        assert_eq!(
            next_wakeup_delay(false, false, false, frame, toast_err_until, now),
            TICK_IDLE
        );
        // Proche de l'échéance (< 500 ms), le réveil se cale exactement sur `toast_until`.
        let near_expiry = Some(now + Duration::from_millis(120));
        assert_eq!(
            next_wakeup_delay(false, false, false, frame, near_expiry, now),
            Duration::from_millis(120)
        );

        // Survol stationnaire 500 ms pour l'infobulle, puis 0 FPS une fois affichée.
        let tooltip_deadline = Some(now + TOOLTIP_HOVER_DELAY);
        assert_eq!(TOOLTIP_HOVER_DELAY, Duration::from_millis(500));
        assert_eq!(
            next_wakeup_delay(false, false, false, frame, tooltip_deadline, now),
            Duration::from_millis(500)
        );
        let remaining_tooltip = Some(now + Duration::from_millis(180));
        assert_eq!(
            next_wakeup_delay(false, false, false, frame, remaining_tooltip, now),
            Duration::from_millis(180)
        );
        assert_eq!(
            next_wakeup_delay(false, false, false, frame, None, now),
            TICK_IDLE
        );
    }

    #[test]
    fn load_progress_tracker_respects_300ms_threshold_time_curve_and_fade_out() {
        let t0 = Instant::now();
        let mut tracker = LoadProgressTracker::default();
        tracker.start(t0);

        // Avant le seuil Fluent de 300 ms : barre masquée et réveil calé sur 300 ms.
        let early = tracker.step(true, t0 + Duration::from_millis(200), false, 0.0, 1.0);
        assert_eq!(early.progress, 0.0);
        assert!(!early.loading_active);
        assert_eq!(early.next_deadline, Some(t0 + LOAD_BAR_THRESHOLD));

        // Si le chargement se termine avant 300 ms : aucun flash, retour immédiat à 0 FPS.
        let fast_done = tracker.step(false, t0 + Duration::from_millis(220), false, 0.0, 1.0);
        assert_eq!(fast_done.progress, 0.0);
        assert!(!fast_done.animating);
        assert!(!tracker.is_fading(false));

        // Chargement réel >= 300 ms : progression asymptotique pilotée par le temps vers ~0,92.
        tracker.start(t0);
        let s1 = tracker.step(true, t0 + Duration::from_millis(300), false, 0.0, 1.0);
        let s2 = tracker.step(
            true,
            t0 + Duration::from_millis(1200),
            false,
            s1.progress,
            1.0,
        );
        let s3 = tracker.step(true, t0 + Duration::from_secs(6), false, s2.progress, 1.0);
        assert!(s1.progress > 0.0 && s1.loading_active);
        assert!(s2.progress > s1.progress);
        assert!(s3.progress > s2.progress && s3.progress <= LOAD_BAR_CAP);

        // Fin du chargement : atteint 1,0 puis fondu 140 ms avant retour à 0 FPS.
        let finish_at = t0 + Duration::from_secs(6);
        let start_done = tracker.step(false, finish_at, false, s3.progress, 1.0);
        assert!(start_done.animating);
        assert!(tracker.is_fading(false));

        let mid_complete = tracker.step(
            false,
            finish_at + LOAD_BAR_COMPLETE_DURATION / 2,
            false,
            start_done.progress,
            1.0,
        );
        assert!(mid_complete.progress > start_done.progress && mid_complete.progress < 1.0);
        assert_eq!(mid_complete.alpha, 1.0);

        let mid_fade = tracker.step(
            false,
            finish_at + LOAD_BAR_COMPLETE_DURATION + LOAD_BAR_FADE_DURATION / 2,
            false,
            1.0,
            1.0,
        );
        assert_eq!(mid_fade.progress, 1.0);
        assert!(mid_fade.alpha > 0.0 && mid_fade.alpha < 1.0);
        assert!(mid_fade.animating);

        let settled = tracker.step(
            false,
            finish_at
                + LOAD_BAR_COMPLETE_DURATION
                + LOAD_BAR_FADE_DURATION
                + Duration::from_millis(5),
            false,
            1.0,
            mid_fade.alpha,
        );
        assert_eq!(settled.progress, 0.0);
        assert_eq!(settled.alpha, 1.0);
        assert!(!settled.animating);
        assert!(!tracker.is_fading(false));

        // En mode reduced_motion : pas de ticks forcés ni d'animation de sortie.
        tracker.start(t0);
        let rm_active = tracker.step(true, t0 + Duration::from_millis(500), true, 0.0, 1.0);
        assert!(rm_active.progress > 0.0);
        assert!(!rm_active.loading_active);
        let rm_done = tracker.step(
            false,
            t0 + Duration::from_millis(600),
            true,
            rm_active.progress,
            1.0,
        );
        assert_eq!(rm_done.progress, 0.0);
        assert!(!rm_done.animating);
    }

    #[test]
    fn focus_origin_restores_control_or_webview_on_close() {
        let mut b = BrowserState::new_with_defaults(0);
        b.open_url_in_new_tab("https://exemple.test/", 1);
        let ui = UiState::default();
        let frame = build_frame(&RenderInput {
            browser: &b,
            ui: &ui,
            theme: imagine_core::ResolvedTheme::Light,
            chrome_translucent_effective: false,
            platform: PlatformChrome::current(),
            memory: imagine_platform::MemorySnapshot {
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
            inline_overlay: true,
            overlay_opaque: false,
            floating_separate_layer: false,
            native_glass_active: false,
            data: imagine_ui::PageData::default(),
        });

        assert_eq!(
            decide_focus_restore(
                FocusOrigin::Control {
                    action: UiAction::ToggleMenu,
                    keyboard_visible: true,
                },
                Some(&frame),
                &ui,
                true,
            ),
            FocusRestoreDecision::RestoreControl {
                action: UiAction::ToggleMenu,
                keyboard_visible: true,
            }
        );
        assert_eq!(
            decide_focus_restore(FocusOrigin::WebView, Some(&frame), &ui, true),
            FocusRestoreDecision::RestoreWebView
        );
        // Contrôle disparu à la fermeture sur une page Web -> retour à la WebView.
        assert_eq!(
            decide_focus_restore(
                FocusOrigin::Control {
                    action: UiAction::OpenAddPassword,
                    keyboard_visible: true,
                },
                Some(&frame),
                &ui,
                true,
            ),
            FocusRestoreDecision::RestoreWebView
        );
    }

    #[test]
    fn lot3_motion_channels_sizing_toggle_export_immediate_close_and_reduced_motion() {
        assert_eq!(std::mem::size_of::<imagine_gpu::QuadInstance>(), 96);
        assert!(std::mem::size_of::<MotionEngine>() <= 1024);

        let now = Instant::now();
        let mut engine = MotionEngine::default();
        let toggle_key = UiAction::ToggleAdblock.anim_tag();
        for (key, dur) in [
            (AnimKey::MainMenu, MotionDuration::FAST),
            (AnimKey::Omnibox, MotionDuration::FAST),
            (AnimKey::Dialog, MotionDuration::NORMAL),
            (AnimKey::FindBar, MotionDuration::FAST),
            (AnimKey::PasswordBar, MotionDuration::FAST),
            (AnimKey::PageTransition, MotionDuration::FAST),
            (AnimKey::Toggle(toggle_key), MotionDuration::FAST),
        ] {
            engine.start(key, 0.0, 1.0, dur, now, false);
        }
        engine.start_ease_in_out(
            AnimKey::TabIndicator,
            0.0,
            1.0,
            MotionDuration::NORMAL,
            now,
            false,
        );
        assert!(engine.is_animating());

        // Mi-course : toutes les animations actives avancent et le Toggle est exporté dans MotionSnapshot.
        assert!(engine.step(now + Duration::from_millis(70), false));
        let mut snap = imagine_ui::MotionSnapshot::default();
        engine.sync_snapshot(&mut snap);
        assert!(snap.main_menu > 0.0 && snap.main_menu < 1.0);
        assert!(snap.omnibox > 0.0 && snap.omnibox < 1.0);
        assert!(snap.dialog > 0.0 && snap.dialog < 1.0);
        assert!(snap.find_bar > 0.0 && snap.find_bar < 1.0);
        assert!(snap.password_bar > 0.0 && snap.password_bar < 1.0);
        assert!(snap.page_transition > 0.0 && snap.page_transition < 1.0);
        assert!(snap.tab_indicator > 0.0 && snap.tab_indicator < 1.0);
        let t_val = snap.toggle_value(toggle_key, true);
        assert!(t_val > 0.0 && t_val < 1.0);

        // Fermeture immédiate de MainMenu et Omnibox : annule immédiatement ces canaux.
        engine.cancel(AnimKey::MainMenu);
        engine.cancel(AnimKey::Omnibox);
        engine.sync_snapshot(&mut snap);
        assert_eq!(snap.main_menu, 1.0);
        assert_eq!(snap.omnibox, 1.0);

        // Convergence complète à 0 FPS au repos (`is_animating() == false`).
        engine.step(
            now + MotionDuration::NORMAL + Duration::from_millis(5),
            false,
        );
        assert!(!engine.is_animating());
        engine.sync_snapshot(&mut snap);
        assert_eq!(snap.dialog, 1.0);
        assert_eq!(snap.tab_indicator, 1.0);
        assert_eq!(snap.toggle_value(toggle_key, true), 1.0);

        // Respect strict de reduced_motion == true : transition 0 ms, aucune animation en cours.
        let mut rm = MotionEngine::default();
        for key in [
            AnimKey::MainMenu,
            AnimKey::Omnibox,
            AnimKey::Dialog,
            AnimKey::FindBar,
            AnimKey::PasswordBar,
            AnimKey::PageTransition,
            AnimKey::TabIndicator,
            AnimKey::Toggle(toggle_key),
        ] {
            rm.start(key, 0.0, 1.0, MotionDuration::NORMAL, now, true);
        }
        assert!(!rm.is_animating());
        rm.sync_snapshot(&mut snap);
        assert_eq!(snap.tab_indicator, 1.0);
        assert_eq!(snap.dialog, 1.0);
        assert_eq!(snap.toggle_value(toggle_key, true), 1.0);
    }

    const SCROLL_TEST_SIZE: (f32, f32) = (900.0, 480.0);

    fn scroll_history() -> Vec<HistoryEntry> {
        (0..120)
            .map(|i| HistoryEntry {
                id: i,
                url: format!("https://site-{i}.test/"),
                title: format!("Page {i}"),
                visit_count: 1,
                last_visited_ms: 1_700_000_000_000 - i as u64 * 60_000,
            })
            .collect()
    }

    fn scroll_input<'a>(
        browser: &'a BrowserState,
        ui: &'a UiState,
        data: imagine_ui::PageData<'a>,
    ) -> RenderInput<'a> {
        RenderInput {
            browser,
            ui,
            theme: imagine_core::ResolvedTheme::Light,
            chrome_translucent_effective: false,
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
            width: SCROLL_TEST_SIZE.0,
            height: SCROLL_TEST_SIZE.1,
            resize_inset: 0.0,
            inline_overlay: true,
            overlay_opaque: false,
            floating_separate_layer: false,
            native_glass_active: false,
            data,
        }
    }

    fn browser_on(page: InternalPage) -> BrowserState {
        let mut browser = BrowserState::new_with_defaults(0);
        browser.settings.layout = LayoutMode::Horizontal;
        browser.navigate_active(page.url(), 1);
        browser
    }

    #[test]
    fn passive_overlay_lets_the_pointer_through_on_every_platform() {
        let browser = browser_on(InternalPage::NewTab);
        let ui = UiState {
            split_drop_edge: Some(SplitEdge::Right),
            ..UiState::default()
        };
        let menu = UiState {
            menu_open: true,
            ..UiState::default()
        };
        for platform in [PlatformChrome::MacOs, PlatformChrome::Windows] {
            let passthrough = |ui: &UiState| {
                build_frame(&RenderInput {
                    platform,
                    inline_overlay: false,
                    ..scroll_input(&browser, ui, imagine_ui::PageData::default())
                })
                .overlay_pointer_passthrough
            };
            // Fenêtre neuve : elle capte la souris tant que rien n'est appliqué.
            assert_eq!(passthrough_change(false, passthrough(&ui)), Some(true));
            assert_eq!(passthrough_change(false, passthrough(&menu)), None);
            // Fenêtre réutilisée par une couche interactive : elle capte de nouveau les clics.
            assert_eq!(passthrough_change(true, passthrough(&menu)), Some(false));
            assert_eq!(passthrough_change(true, passthrough(&ui)), None);
        }
    }

    #[test]
    fn click_after_cursor_left_without_a_move_still_triggers_its_action() {
        let mut ui = UiState::default();
        assert!(!pointer_in_window(PointerSignal::Left));
        // L'infobulle apparaît (`CursorLeft`), puis l'utilisateur clique sans bouger.
        let inside = pointer_in_window(PointerSignal::Pressed);
        ui.begin_press(UiAction::Reload);
        let hit = release_hit(inside, || Some(UiAction::Reload));
        assert_eq!(
            handle_deferred_release(&mut ui, hit, false),
            (true, Some(UiAction::Reload))
        );

        // Quitter la fenêtre bouton enfoncé annule toujours l'action.
        ui.begin_press(UiAction::Reload);
        let inside = pointer_in_window(PointerSignal::Left);
        let hit = release_hit(inside, || Some(UiAction::Reload));
        assert_eq!(handle_deferred_release(&mut ui, hit, false), (true, None));
    }

    #[test]
    fn tab_reaches_controls_below_the_viewport_and_scrolls_them_into_view() {
        let history = scroll_history();
        let browser = browser_on(InternalPage::History);
        let data = || imagine_ui::PageData {
            history: &history,
            ..imagine_ui::PageData::default()
        };
        let mut ui = UiState::default();
        let last = UiAction::OpenUrl(history[119].url.clone());
        let mut reached = false;
        for _ in 0..400 {
            let frame = build_frame(&scroll_input(&browser, &ui, data()));
            let next = next_keyboard_focus(&frame, &browser, &ui, false).unwrap();
            if let Some((view, y)) = next.reveal {
                assert_eq!(view, ScrollView::Page);
                assert!((0.0..=frame.page_max_scroll_y).contains(&y));
                set_scroll_offset(&mut ui, view, y);
            }
            ui.focused_action = Some(next.action.clone());
            let frame = build_frame(&scroll_input(&browser, &ui, data()));
            if let Some(target) = frame
                .page_focus_targets
                .iter()
                .find(|target| target.action == next.action)
            {
                let view = frame.page_scroll_viewport.unwrap();
                assert!(
                    target.rect.y >= view.y - 0.5
                        && target.rect.y + target.rect.height <= view.y + view.height + 0.5,
                    "{:?} hors de la vue",
                    next.action
                );
            }
            if next.action == last {
                reached = true;
                break;
            }
        }
        assert!(reached, "la dernière ligne doit être atteinte par Tab");
        assert!(ui.page_scroll_y > 0.0);

        // Maj+Tab depuis le premier contrôle boucle sur la fin de la liste, hors écran.
        let mut ui = UiState::default();
        let frame = build_frame(&scroll_input(&browser, &ui, data()));
        ui.focused_action = Some(frame.keyboard_targets(&ui)[0].action.clone());
        let next = next_keyboard_focus(&frame, &browser, &ui, true).unwrap();
        assert!(matches!(next.reveal, Some((ScrollView::Page, y)) if y > 0.0));
        let target = frame.page_focus_targets.last().unwrap();
        let view = frame.page_scroll_viewport.unwrap();
        assert_eq!(next.action, target.action);
        assert!(target.rect.y > view.y + 2.0 * view.height);
        // Un contrôle hors écran peut aussi retrouver le focus à la fermeture d'une modale.
        assert_eq!(
            decide_focus_restore(
                FocusOrigin::Control {
                    action: target.action.clone(),
                    keyboard_visible: true,
                },
                Some(&frame),
                &ui,
                false,
            ),
            FocusRestoreDecision::RestoreControl {
                action: target.action.clone(),
                keyboard_visible: true,
            }
        );
    }

    #[test]
    fn wheel_never_scrolls_past_the_content() {
        let history = scroll_history();
        let downloads = (0..60)
            .map(|id| DownloadItem {
                id,
                url: format!("https://site.test/{id}.pdf"),
                filename: format!("{id}.pdf"),
                path: format!("/tmp/{id}.pdf"),
                status: DownloadStatus::Completed,
                started_at_ms: 0,
                received_bytes: 1,
                total_bytes: 1,
            })
            .collect::<Vec<_>>();
        let data = || imagine_ui::PageData {
            history: &history,
            downloads: &downloads,
            ..imagine_ui::PageData::default()
        };
        let pointer = (450.0, 300.0);
        for page in [
            InternalPage::History,
            InternalPage::Downloads,
            InternalPage::Settings,
        ] {
            let browser = browser_on(page);
            let mut ui = UiState::default();
            let frame = build_frame(&scroll_input(&browser, &ui, data()));
            let WheelTarget::Area(Some(area)) = wheel_target(&frame, &browser, pointer) else {
                panic!("{page:?} doit défiler");
            };
            assert_eq!(area.view, ScrollView::Page);
            assert!(area.max > 0.0 && area.max == frame.page_max_scroll_y);
            for _ in 0..3 {
                let y = area.scrolled_by(&ui, 1_000_000.0);
                set_scroll_offset(&mut ui, area.view, y);
                assert_eq!(ui.page_scroll_y, frame.page_max_scroll_y, "{page:?}");
            }
            // Pas de zone morte : le premier cran vers le haut agit aussitôt.
            assert_eq!(area.scrolled_by(&ui, -10.0), area.max - 10.0);
            assert_eq!(area.scrolled_by(&ui, -1_000_000.0), 0.0);
        }

        // Une page courte ne défile pas du tout.
        let browser = browser_on(InternalPage::History);
        let ui = UiState::default();
        let empty = build_frame(&scroll_input(
            &browser,
            &ui,
            imagine_ui::PageData::default(),
        ));
        match wheel_target(&empty, &browser, pointer) {
            WheelTarget::Area(area) => {
                assert_eq!(area.map_or(0.0, |area| area.scrolled_by(&ui, 500.0)), 0.0)
            }
            WheelTarget::InactivePane => panic!("aucun Split ouvert"),
        }

        let mut ui = UiState {
            onboarding: Some(imagine_ui::OnboardingState::default()),
            ..UiState::default()
        };
        let frame = build_frame(&RenderInput {
            height: 320.0,
            ..scroll_input(&browser, &ui, data())
        });
        let area = ScrollArea::onboarding(&frame).expect("zone défilante de l'assistant");
        assert!(area.max > 0.0 && area.max == frame.onboarding_max_scroll_y);
        let y = area.scrolled_by(&ui, 1_000_000.0);
        assert!(set_scroll_offset(&mut ui, area.view, y));
        assert_eq!(ui.onboarding.as_ref().unwrap().scroll_y, area.max);
        assert_eq!(area.scrolled_by(&ui, -1_000_000.0), 0.0);
    }

    #[test]
    fn wheel_and_scroll_keys_pick_the_panel_under_use() {
        let history = scroll_history();
        let browser = browser_on(InternalPage::History);
        let data = || imagine_ui::PageData {
            history: &history,
            ..imagine_ui::PageData::default()
        };
        let mut ui = UiState {
            customize_open: true,
            ..UiState::default()
        };
        let frame = build_frame(&scroll_input(&browser, &ui, data()));
        let panel = frame.customize_panel_rect.unwrap();
        let over_panel = (panel.x + panel.width / 2.0, panel.y + panel.height / 2.0);
        let view = frame.page_scroll_viewport.unwrap();
        let over_page = (view.x + 20.0, view.y + view.height / 2.0);
        let wheel = |point| match wheel_target(&frame, &browser, point) {
            WheelTarget::Area(area) => area.map(|area| area.view),
            WheelTarget::InactivePane => None,
        };
        assert_eq!(wheel(over_panel), Some(ScrollView::Customize));
        assert_eq!(wheel(over_page), Some(ScrollView::Page));

        let keys = |ui: &UiState, point| keyboard_scroll_area(&frame, &browser, ui, point).unwrap();
        assert_eq!(keys(&ui, over_page).view, ScrollView::Page);
        assert_eq!(keys(&ui, over_panel).view, ScrollView::Customize);
        ui.focused_action = Some(frame.customize_focus_targets[0].action.clone());
        assert_eq!(keys(&ui, over_page).view, ScrollView::Customize);

        // Sans page défilable, l'image recopie Personnaliser : `page_scroll_y` n'est pas concerné.
        let new_tab = browser_on(InternalPage::NewTab);
        let ui = UiState {
            customize_open: true,
            page_scroll_y: 40.0,
            customize_scroll_y: 1_000_000.0,
            ..UiState::default()
        };
        let frame = build_frame(&scroll_input(&new_tab, &ui, data()));
        assert!(frame.customize_scroll_viewport.is_some());
        assert_eq!(ScrollArea::page(&frame, &new_tab), None);
        assert_eq!(
            scroll_corrections(&frame, &new_tab, &ui),
            [(ScrollView::Customize, frame.customize_max_scroll_y)]
        );
    }

    #[test]
    fn wheel_in_split_scrolls_the_active_page_and_leaves_inactive_panes_apart() {
        let history = scroll_history();
        let mut browser = BrowserState::new_empty_with_id_base(1);
        browser.settings.layout = LayoutMode::Horizontal;
        let web = browser.open_url_in_new_tab("https://web.example", 0);
        let page = browser.open_url_in_new_tab(InternalPage::History.url(), 0);
        browser.split_tabs_together(&[page, web], None, 1);
        browser.activate_tab(page, 2);
        let ui = UiState::default();
        let frame = build_frame(&scroll_input(
            &browser,
            &ui,
            imagine_ui::PageData {
                history: &history,
                ..imagine_ui::PageData::default()
            },
        ));
        assert!(frame.split_active);
        let center = |tab| {
            let (_, rect) = frame.pane_rects.iter().find(|(id, _)| *id == tab).unwrap();
            (rect.x + rect.width / 2.0, rect.y + rect.height / 2.0)
        };
        let WheelTarget::Area(Some(area)) = wheel_target(&frame, &browser, center(page)) else {
            panic!("le panneau actif doit défiler");
        };
        assert_eq!(area.view, ScrollView::Page);
        assert_eq!(area.scrolled_by(&ui, 1_000_000.0), frame.page_max_scroll_y);
        assert!(frame.page_max_scroll_y > 0.0);
        assert_eq!(
            wheel_target(&frame, &browser, center(web)),
            WheelTarget::InactivePane
        );
    }

    #[test]
    fn scroll_keys_move_by_page_and_stay_with_the_layer_that_owns_them() {
        for (key, expected) in [
            (NamedKey::PageUp, ScrollKey::PageUp),
            (NamedKey::PageDown, ScrollKey::PageDown),
            (NamedKey::Home, ScrollKey::Home),
            (NamedKey::End, ScrollKey::End),
        ] {
            assert_eq!(
                scroll_key(&Key::Named(key), ModifiersState::empty()),
                Some(expected)
            );
            assert_eq!(scroll_key(&Key::Named(key), ModifiersState::CONTROL), None);
        }
        assert_eq!(
            scroll_key(&Key::Named(NamedKey::ArrowDown), ModifiersState::empty()),
            None
        );

        let area = ScrollArea {
            view: ScrollView::Page,
            viewport: Rect {
                x: 0.0,
                y: 100.0,
                width: 800.0,
                height: 400.0,
            },
            max: 1000.0,
        };
        let mut ui = UiState::default();
        let mut press = |key| {
            let y = area.after_key(&ui, key);
            set_scroll_offset(&mut ui, area.view, y);
            y
        };
        assert_eq!(press(ScrollKey::PageUp), 0.0);
        assert_eq!(press(ScrollKey::PageDown), 360.0);
        assert_eq!(press(ScrollKey::PageDown), 720.0);
        assert_eq!(press(ScrollKey::PageDown), 1000.0);
        assert_eq!(press(ScrollKey::PageUp), 640.0);
        assert_eq!(press(ScrollKey::End), 1000.0);
        assert_eq!(press(ScrollKey::Home), 0.0);

        assert!(page_receives_scroll_keys(&UiState::default()));
        assert!(page_receives_scroll_keys(&UiState {
            customize_open: true,
            ..UiState::default()
        }));
        for (layer, ui) in [
            (
                "omnibox",
                UiState {
                    omnibox_open: true,
                    ..UiState::default()
                },
            ),
            (
                "menu",
                UiState {
                    menu_open: true,
                    ..UiState::default()
                },
            ),
            (
                "formulaire",
                UiState {
                    add_password_open: true,
                    ..UiState::default()
                },
            ),
            (
                "confirmation",
                UiState {
                    pending_confirmation: Some(imagine_ui::PendingConfirmation::ClearHistory),
                    ..UiState::default()
                },
            ),
            (
                "extension",
                UiState {
                    extension_pending_remove: Some("id".into()),
                    ..UiState::default()
                },
            ),
        ] {
            assert!(!page_receives_scroll_keys(&ui), "{layer}");
        }
    }

    #[test]
    fn stored_scroll_follows_shorter_content_but_survives_a_missing_view() {
        let history = scroll_history();
        let browser = browser_on(InternalPage::History);
        let ui = UiState {
            page_scroll_y: 1_000_000.0,
            ..UiState::default()
        };
        let long = build_frame(&scroll_input(
            &browser,
            &ui,
            imagine_ui::PageData {
                history: &history,
                ..imagine_ui::PageData::default()
            },
        ));
        assert_eq!(
            scroll_corrections(&long, &browser, &ui),
            [(ScrollView::Page, long.page_max_scroll_y)]
        );
        // Filtrage : la liste raccourcit et la position mémorisée suit.
        let short = build_frame(&scroll_input(
            &browser,
            &ui,
            imagine_ui::PageData {
                history: &history[..12],
                ..imagine_ui::PageData::default()
            },
        ));
        assert!(short.page_max_scroll_y < long.page_max_scroll_y);
        assert_eq!(
            scroll_corrections(&short, &browser, &ui),
            [(ScrollView::Page, short.page_max_scroll_y)]
        );

        // Mode Lecture : la position restaurée attend le chargement de l'article.
        let mut browser = BrowserState::new_with_defaults(0);
        browser.navigate_active("https://exemple.test/article", 1);
        browser.tabs[0].engine = EngineKind::Reader;
        let ui = UiState {
            reader_scroll_y: 900.0,
            ..UiState::default()
        };
        let loading = build_frame(&scroll_input(
            &browser,
            &ui,
            imagine_ui::PageData::default(),
        ));
        assert_eq!(scroll_corrections(&loading, &browser, &ui), []);
        let doc = ReaderDocument {
            url: "https://exemple.test/article".into(),
            title: "Article".into(),
            byline: None,
            blocks: vec![imagine_engine::ReaderBlock::Paragraph(
                "Texte. ".repeat(400),
            )],
            word_count: 400,
            estimated_bytes: 0,
        };
        let loaded = build_frame(&RenderInput {
            reader_doc: Some(&doc),
            ..scroll_input(&browser, &ui, imagine_ui::PageData::default())
        });
        let area = ScrollArea::page(&loaded, &browser).unwrap();
        assert_eq!(area.view, ScrollView::Reader);
        assert!(area.max > 0.0);
        let ui = UiState {
            reader_scroll_y: area.max + 1.0,
            ..UiState::default()
        };
        assert_eq!(
            scroll_corrections(&loaded, &browser, &ui),
            [(ScrollView::Reader, area.max)]
        );
    }

    #[test]
    fn focus_returns_to_its_origin_on_the_frame_built_without_the_dialog() {
        let browser = browser_on(InternalPage::Passwords);
        let origin = UiAction::OpenAddPassword;
        let restore = |frame: &FrameOutput, ui: &UiState| {
            decide_focus_restore(
                FocusOrigin::Control {
                    action: origin.clone(),
                    keyboard_visible: true,
                },
                Some(frame),
                ui,
                false,
            )
        };
        let mut open = UiState {
            add_password_open: true,
            ..UiState::default()
        };
        open.motion.dialog = 1.0;
        let with_dialog = build_frame(&scroll_input(
            &browser,
            &open,
            imagine_ui::PageData::default(),
        ));
        let closed = UiState::default();
        let without_dialog = build_frame(&scroll_input(
            &browser,
            &closed,
            imagine_ui::PageData::default(),
        ));
        // L'image de la modale confine le focus : elle ferait oublier le contrôle d'origine.
        assert_eq!(restore(&with_dialog, &closed), FocusRestoreDecision::NoOp);
        assert_eq!(
            restore(&without_dialog, &closed),
            FocusRestoreDecision::RestoreControl {
                action: origin.clone(),
                keyboard_visible: true,
            }
        );
    }

    #[test]
    fn finished_download_is_always_named_and_matched() {
        assert_eq!(
            download_name("/tmp/rapport.pdf", "https://a.test/x"),
            "rapport.pdf"
        );
        assert_eq!(
            download_name("", "https://a.test/docs/rapport.pdf?v=2#p1"),
            "rapport.pdf"
        );
        assert_eq!(download_name("", ""), "fichier");

        let item = DownloadItem {
            id: 1,
            url: "https://a.test/x".into(),
            filename: "x (1)".into(),
            path: "/tmp/x (1)".into(),
            status: DownloadStatus::InProgress,
            started_at_ms: 0,
            received_bytes: 0,
            total_bytes: 0,
        };
        assert!(completes_download(&item, &item.url, &item.path));
        assert!(!completes_download(&item, &item.url, "/tmp/x"));
        assert!(!completes_download(&item, "https://a.test/y", ""));
        // macOS : l'événement de fin arrive sans chemin.
        assert!(completes_download(&item, &item.url, ""));
        let done = DownloadItem {
            status: DownloadStatus::Completed,
            ..item
        };
        assert!(!completes_download(&done, &done.url, ""));
    }
}
