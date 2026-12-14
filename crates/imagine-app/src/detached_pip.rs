//! Fenêtre Picture-in-Picture autonome : création, gestes, événements et réconciliation stricte.

use std::sync::Arc;

use imagine_core::{EngineKind, PipDragMode, TabId};
use imagine_engine::{PipAction, Rect};
use imagine_platform::{configure_pip_window, set_window_frame};
use imagine_ui::{PlatformChrome, UiAction, UiState};
use winit::dpi::{LogicalPosition, LogicalSize, PhysicalPosition, PhysicalSize, Position, Size};
use winit::event::WindowEvent;
use winit::event_loop::ActiveEventLoop;
use winit::window::{Icon, Window, WindowId, WindowLevel};

use super::super::{pip_target, update_pip_aspect, WindowContext};
use super::App;

/// Géométrie d'une fenêtre PiP détachée.
/// - `(x, y)` : origine écran dans le repère de l'OS (points logiques sur macOS, pixels physiques sur Windows).
/// - `(width, height)` : taille logique (points / DIP) utilisée pour le ratio, les bornes min/max et la WebView.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct DetachedPipFrame {
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) width: f32,
    pub(super) height: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct DetachedPipDragState {
    pub(super) mode: PipDragMode,
    pub(super) start_frame: DetachedPipFrame,
    pub(super) start_scale: f64,
    pub(super) start_cursor: Option<(f64, f64)>,
    pub(super) base_delta: (f64, f64),
    pub(super) last_delta: (f64, f64),
}

pub(super) struct DetachedPipWindow {
    pub(super) window: Arc<Window>,
    pub(super) owner_key: u32,
    pub(super) tab: TabId,
    pub(super) frame: DetachedPipFrame,
    pub(super) drag: Option<DetachedPipDragState>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DetachedPipReconcile {
    /// Le PiP détaché reste valide et actif dans sa fenêtre dédiée.
    Keep,
    /// L'onglet, la fenêtre propriétaire ou la WebView n'existe plus :
    /// détruire l'éventuelle WebView avant de fermer la fenêtre PiP.
    DropTabAndClose,
    /// L'onglet survit mais ne doit plus être en PiP détaché (redevenu visible,
    /// PiP arrêté, plein écran ou onboarding) : reparenter la WebView vers le propriétaire
    /// avant de fermer la fenêtre PiP.
    ReparentToOwnerAndClose { clear_overlay: bool },
}

pub(super) fn classify_detached_pip(
    owner_exists: bool,
    tab_in_owner: bool,
    has_live_webview: bool,
    pip_active_on_tab: bool,
    tab_visible_in_owner: bool,
    blocked_by_owner_mode: bool,
) -> DetachedPipReconcile {
    if !owner_exists || !tab_in_owner || !has_live_webview {
        DetachedPipReconcile::DropTabAndClose
    } else if tab_visible_in_owner || !pip_active_on_tab || blocked_by_owner_mode {
        DetachedPipReconcile::ReparentToOwnerAndClose {
            clear_overlay: true,
        }
    } else {
        DetachedPipReconcile::Keep
    }
}

pub(super) fn pip_window_title(tab_title: &str) -> String {
    let trimmed = tab_title.trim();
    if trimmed.is_empty() {
        "Imagine — Vidéo".to_owned()
    } else {
        format!("Imagine — {trimmed}")
    }
}

fn screen_unit_per_logical(platform: PlatformChrome, scale: f64) -> f64 {
    match platform {
        PlatformChrome::Windows => scale.max(0.25),
        PlatformChrome::MacOs => 1.0,
    }
}

fn phys_to_screen(pos: (i32, i32), platform: PlatformChrome, scale: f64) -> (f64, f64) {
    match platform {
        PlatformChrome::Windows => (f64::from(pos.0), f64::from(pos.1)),
        PlatformChrome::MacOs => {
            let s = scale.max(0.25);
            (f64::from(pos.0) / s, f64::from(pos.1) / s)
        }
    }
}

pub(super) fn frame_to_os_rect(
    frame: DetachedPipFrame,
    platform: PlatformChrome,
    scale: f64,
) -> (f64, f64, f64, f64) {
    let unit = screen_unit_per_logical(platform, scale);
    (
        frame.x,
        frame.y,
        f64::from(frame.width) * unit,
        f64::from(frame.height) * unit,
    )
}

fn pip_drag_axes(mode: PipDragMode) -> (i8, i8) {
    match mode {
        PipDragMode::Move => (0, 0),
        PipDragMode::North => (0, -1),
        PipDragMode::South => (0, 1),
        PipDragMode::West => (-1, 0),
        PipDragMode::East => (1, 0),
        PipDragMode::NorthWest => (-1, -1),
        PipDragMode::NorthEast => (1, -1),
        PipDragMode::SouthWest => (-1, 1),
        PipDragMode::SouthEast => (1, 1),
    }
}

pub(super) fn detached_pip_initial_frame(
    owner_inner_phys: Option<(i32, i32)>,
    owner_scale: f64,
    inline_rect: Rect,
    aspect: f32,
    platform: PlatformChrome,
) -> DetachedPipFrame {
    let local = imagine_ui::detached_pip_initial_rect((0.0, 0.0), inline_rect, aspect);
    let unit = screen_unit_per_logical(platform, owner_scale);
    let origin = owner_inner_phys
        .map(|pos| phys_to_screen(pos, platform, owner_scale))
        .unwrap_or((100.0 * unit, 100.0 * unit));
    DetachedPipFrame {
        x: origin.0 + f64::from(local.x) * unit,
        y: origin.1 + f64::from(local.y) * unit,
        width: local.width,
        height: local.height,
    }
}

pub(super) fn detached_pip_drag_frame(
    drag: &mut DetachedPipDragState,
    current_cursor: Option<(f64, f64)>,
    fallback_logical_delta: (f32, f32),
    aspect: f32,
    platform: PlatformChrome,
    current_scale: f64,
) -> DetachedPipFrame {
    let current_unit = screen_unit_per_logical(platform, current_scale);
    let (raw_dx, raw_dy) = match drag.start_cursor.zip(current_cursor) {
        Some((start, current)) => (current.0 - start.0, current.1 - start.1),
        None => (
            f64::from(fallback_logical_delta.0) * current_unit,
            f64::from(fallback_logical_delta.1) * current_unit,
        ),
    };
    drag.last_delta = (raw_dx, raw_dy);
    let screen_dx = raw_dx - drag.base_delta.0;
    let screen_dy = raw_dy - drag.base_delta.1;

    if drag.mode == PipDragMode::Move {
        return DetachedPipFrame {
            x: drag.start_frame.x + screen_dx,
            y: drag.start_frame.y + screen_dy,
            width: drag.start_frame.width,
            height: drag.start_frame.height,
        };
    }

    let local_start = Rect {
        x: 0.0,
        y: 0.0,
        width: drag.start_frame.width,
        height: drag.start_frame.height,
    };
    let local_next = imagine_ui::apply_detached_pip_drag(
        local_start,
        drag.mode,
        (screen_dx / current_unit) as f32,
        (screen_dy / current_unit) as f32,
        aspect,
    );
    let start_unit = screen_unit_per_logical(platform, drag.start_scale);
    let (horizontal, vertical) = pip_drag_axes(drag.mode);
    let ax_factor = f64::from(1 - horizontal) * 0.5;
    let ay_factor = f64::from(1 - vertical) * 0.5;
    let anchor_x = drag.start_frame.x + f64::from(drag.start_frame.width) * start_unit * ax_factor;
    let anchor_y = drag.start_frame.y + f64::from(drag.start_frame.height) * start_unit * ay_factor;
    DetachedPipFrame {
        x: anchor_x - f64::from(local_next.width) * current_unit * ax_factor,
        y: anchor_y - f64::from(local_next.height) * current_unit * ay_factor,
        width: local_next.width,
        height: local_next.height,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_detached_aspect_change(
    ui: &mut UiState,
    tab: TabId,
    width: u32,
    height: u32,
    content: Option<Rect>,
    current_frame: DetachedPipFrame,
    platform: PlatformChrome,
    scale: f64,
    drag: &mut Option<DetachedPipDragState>,
) -> Option<(DetachedPipFrame, (f32, f32))> {
    if !update_pip_aspect(ui, tab, width, height, content) {
        return None;
    }
    let aspect = ui.pip_aspect;
    let local_current = Rect {
        x: 0.0,
        y: 0.0,
        width: current_frame.width,
        height: current_frame.height,
    };
    let local_next = imagine_ui::detached_pip_rect_for_aspect(local_current, aspect);
    let unit = screen_unit_per_logical(platform, scale);
    let frame = DetachedPipFrame {
        x: current_frame.x + f64::from(local_next.x) * unit,
        y: current_frame.y + f64::from(local_next.y) * unit,
        width: local_next.width,
        height: local_next.height,
    };
    let min_size = imagine_ui::detached_pip_min_size(aspect);
    if let Some(drag) = drag.as_mut() {
        // Les deltas reçus restent relatifs au début du geste.
        drag.start_frame = frame;
        drag.start_scale = scale;
        drag.base_delta = drag.last_delta;
    }
    Some((frame, min_size))
}

pub(super) fn load_window_icon() -> Option<Icon> {
    image::load_from_memory_with_format(
        include_bytes!("../../../assets/mascot-64.png"),
        image::ImageFormat::Png,
    )
    .ok()
    .and_then(|image| {
        let rgba = image.into_rgba8();
        let (width, height) = rgba.dimensions();
        Icon::from_rgba(rgba.into_raw(), width, height).ok()
    })
}

fn create_pip_window(
    el: &ActiveEventLoop,
    title: &str,
    frame: DetachedPipFrame,
    owner_scale: f64,
    aspect: f32,
) -> Result<Arc<Window>, String> {
    let (min_w, min_h) = imagine_ui::detached_pip_min_size(aspect);
    let position: Position = if cfg!(target_os = "windows") {
        PhysicalPosition::new(frame.x.round() as i32, frame.y.round() as i32).into()
    } else {
        LogicalPosition::new(frame.x, frame.y).into()
    };
    let inner_size: Size = if cfg!(target_os = "windows") {
        let scale = owner_scale.max(0.25);
        PhysicalSize::new(
            (f64::from(frame.width) * scale).max(1.0).round() as u32,
            (f64::from(frame.height) * scale).max(1.0).round() as u32,
        )
        .into()
    } else {
        LogicalSize::new(f64::from(frame.width), f64::from(frame.height)).into()
    };
    let attrs = Window::default_attributes()
        .with_title(title)
        .with_window_icon(load_window_icon())
        .with_decorations(false)
        .with_transparent(cfg!(target_os = "macos"))
        .with_resizable(false)
        .with_window_level(WindowLevel::AlwaysOnTop)
        .with_inner_size(inner_size)
        .with_min_inner_size(LogicalSize::new(f64::from(min_w), f64::from(min_h)))
        .with_position(position)
        .with_visible(false);
    #[cfg(target_os = "windows")]
    let attrs = {
        use winit::platform::windows::WindowAttributesExtWindows;
        // Évite le décalage de 1 px en haut introduit par `undecorated_shadow(true)` dans WM_NCCALCSIZE :
        // `configure_pip_window` applique DWMWCP_ROUND directement sur la fenêtre borderless.
        attrs
            .with_undecorated_shadow(false)
            .with_no_redirection_bitmap(true)
    };
    let window = Arc::new(
        el.create_window(attrs)
            .map_err(|e| format!("fenêtre PiP : {e}"))?,
    );
    configure_pip_window(&window);
    Ok(window)
}

fn detached_window_frame(window: &Window, fallback: DetachedPipFrame) -> DetachedPipFrame {
    let scale = window.scale_factor();
    let platform = PlatformChrome::current();
    let (x, y) = window
        .outer_position()
        .map(|pos| phys_to_screen((pos.x, pos.y), platform, scale))
        .unwrap_or((fallback.x, fallback.y));
    let size = window.inner_size().to_logical::<f64>(scale);
    let (width, height) = if size.width > 0.0 && size.height > 0.0 {
        (size.width as f32, size.height as f32)
    } else {
        (fallback.width, fallback.height)
    };
    DetachedPipFrame {
        x,
        y,
        width,
        height,
    }
}

fn local_webview_bounds(width: f32, height: f32) -> Rect {
    Rect {
        x: 0.0,
        y: 0.0,
        width: width.max(1.0),
        height: height.max(1.0),
    }
}

impl App {
    pub(super) fn is_detached_pip(&self, owner_key: u32, tab: TabId) -> bool {
        self.detached_pip
            .as_ref()
            .is_some_and(|d| d.owner_key == owner_key && d.tab == tab)
    }

    pub(super) fn is_detached_pip_window(&self, id: WindowId) -> bool {
        self.detached_pip
            .as_ref()
            .is_some_and(|d| d.window.id() == id)
    }

    pub(super) fn detached_pip_dragging(&self) -> bool {
        self.detached_pip.as_ref().is_some_and(|d| d.drag.is_some())
    }

    pub(super) fn toggle_pip_detach(&mut self, el: &ActiveEventLoop, owner_key: u32, tab: TabId) {
        if self.is_detached_pip(owner_key, tab) {
            self.attach_detached_pip(true);
        } else {
            self.detach_pip(el, owner_key, tab);
        }
    }

    fn detach_pip(&mut self, el: &ActiveEventLoop, owner_key: u32, tab: TabId) {
        if self.detached_pip.is_some() {
            self.attach_detached_pip(true);
        }
        let Some(owner_index) = self.window_index(owner_key) else {
            return;
        };
        let Some((frame, owner_scale, aspect, title)) = ({
            let Some(shared) = self.shared.as_ref() else {
                return;
            };
            let owner = &self.windows[owner_index];
            let valid = owner.ui.pip_tab == Some(tab)
                && !owner.browser.visible_tabs().contains(&tab)
                && !owner.ui.content_fullscreen
                && owner.ui.onboarding.is_none()
                && owner
                    .browser
                    .tab(tab)
                    .is_some_and(|t| t.engine == EngineKind::WebView)
                && shared.tabs.has_live_webview(tab);
            if !valid {
                None
            } else {
                let owner_scale = owner.window.scale_factor();
                let owner_inner_phys = owner
                    .window
                    .inner_position()
                    .or_else(|_| owner.window.outer_position())
                    .ok()
                    .map(|pos| (pos.x, pos.y));
                let inline_rect = owner
                    .last_frame
                    .as_ref()
                    .and_then(|frame| {
                        pip_target(&owner.browser, &owner.ui, frame.content_rect, None)
                    })
                    .map(|(_, rect)| rect)
                    .or(owner.ui.pip_custom_rect)
                    .unwrap_or_default();
                let aspect = owner.ui.pip_aspect;
                let frame = detached_pip_initial_frame(
                    owner_inner_phys,
                    owner_scale,
                    inline_rect,
                    aspect,
                    PlatformChrome::current(),
                );
                let title = pip_window_title(
                    owner
                        .browser
                        .tab(tab)
                        .map_or("", |meta| meta.title.as_str()),
                );
                Some((frame, owner_scale, aspect, title))
            }
        }) else {
            return;
        };

        let pip_window = match create_pip_window(el, &title, frame, owner_scale, aspect) {
            Ok(window) => window,
            Err(e) => {
                if let Some(shared) = self.shared.as_mut() {
                    shared.tabs.set_pip_detached(tab, false);
                }
                self.window_error(owner_index, "Fenêtre vidéo détachée indisponible", &e);
                return;
            }
        };

        let reparent_result = {
            let shared = self.shared.as_mut().expect("application initialisée");
            shared.tabs.reparent_tab(tab, &pip_window)
        };
        if let Err(e) = reparent_result {
            drop(pip_window);
            if let Some(shared) = self.shared.as_mut() {
                shared.tabs.set_pip_detached(tab, false);
            }
            self.window_error(
                owner_index,
                "Impossible de détacher la vidéo dans une fenêtre dédiée",
                &e.to_string(),
            );
            return;
        }

        let synced = {
            let shared = self.shared.as_mut().expect("application initialisée");
            let owner = &mut self.windows[owner_index];
            let bounds = local_webview_bounds(frame.width, frame.height);
            shared
                .tabs
                .sync_detached_pip(&mut owner.browser, tab, bounds, &pip_window)
        };
        if !synced {
            let shared = self.shared.as_mut().expect("application initialisée");
            let owner = &mut self.windows[owner_index];
            // Invariant : ne jamais détruire `pip_window` tant que la WebView y est attachée.
            if shared.tabs.reparent_tab(tab, &owner.window).is_err() {
                shared.tabs.drop_tab(tab);
                WindowContext::new(owner, shared).stop_pip(tab, false);
            } else {
                shared.tabs.set_pip_detached(tab, false);
            }
            owner.dirty = true;
            owner.window.request_redraw();
            drop(pip_window);
            self.window_error(
                owner_index,
                "Impossible de détacher la vidéo dans une fenêtre dédiée",
                "WebView PiP indisponible",
            );
            return;
        }

        pip_window.set_visible(true);
        let actual_frame = detached_window_frame(&pip_window, frame);
        self.detached_pip = Some(DetachedPipWindow {
            window: pip_window,
            owner_key,
            tab,
            frame: actual_frame,
            drag: None,
        });
        if let Some(shared) = self.shared.as_mut() {
            shared.detached_pip = Some((owner_key, tab));
        }
        let owner = &mut self.windows[owner_index];
        owner.pip_drag = None;
        owner.dirty = true;
        owner.window.request_redraw();
    }

    /// Rattache proprement la WebView PiP à sa fenêtre navigateur propriétaire puis détruit
    /// la fenêtre PiP dédiée. Garanti sans WebView orpheline.
    pub(super) fn attach_detached_pip(&mut self, keep_inline_overlay: bool) {
        let Some(detached) = self.detached_pip.take() else {
            return;
        };
        let Some(shared) = self.shared.as_mut() else {
            drop(detached);
            return;
        };
        shared.detached_pip = None;

        let owner_index = self
            .windows
            .iter()
            .position(|w| w.key == detached.owner_key);
        if let Some(index) = owner_index {
            let owner = &mut self.windows[index];
            if owner.browser.tab(detached.tab).is_some()
                && shared.tabs.has_live_webview(detached.tab)
            {
                match shared.tabs.reparent_tab(detached.tab, &owner.window) {
                    Ok(()) => {
                        shared.tabs.set_pip_detached(detached.tab, false);
                        if !keep_inline_overlay {
                            shared.tabs.set_pip_overlay(detached.tab, false);
                        } else if owner.window.is_minimized() == Some(true) {
                            owner.window.set_minimized(false);
                        }
                    }
                    Err(e) => {
                        tracing::warn!("rattachement de la WebView PiP impossible : {e}");
                        // Invariant : détruire la WebView avant de détruire sa fenêtre parente.
                        shared.tabs.drop_tab(detached.tab);
                        shared.tabs.stop_pip(
                            &mut owner.browser,
                            &mut owner.ui,
                            detached.tab,
                            false,
                        );
                    }
                }
            } else {
                shared.tabs.drop_tab(detached.tab);
                shared
                    .tabs
                    .stop_pip(&mut owner.browser, &mut owner.ui, detached.tab, false);
            }
            owner.pip_drag = None;
            owner.dirty = true;
            owner.window.request_redraw();
        } else {
            shared.tabs.drop_tab(detached.tab);
        }
        drop(detached);
    }

    pub(super) fn close_detached_pip(&mut self, exit_pip: bool) {
        let Some((owner_key, tab)) = self.detached_pip.as_ref().map(|d| (d.owner_key, d.tab))
        else {
            return;
        };
        self.attach_detached_pip(false);
        let Some(index) = self.window_index(owner_key) else {
            return;
        };
        let Some(shared) = self.shared.as_mut() else {
            return;
        };
        let owner = &mut self.windows[index];
        WindowContext::new(owner, shared).stop_pip(tab, exit_pip);
        owner.dirty = true;
        owner.window.request_redraw();
    }

    pub(super) fn focus_detached_pip_tab(&mut self) {
        let Some(owner_key) = self.detached_pip.as_ref().map(|d| d.owner_key) else {
            return;
        };
        self.attach_detached_pip(false);
        let Some(index) = self.window_index(owner_key) else {
            return;
        };
        let Some(shared) = self.shared.as_mut() else {
            return;
        };
        let owner = &mut self.windows[index];
        owner.window.set_minimized(false);
        owner.window.focus_window();
        WindowContext::new(owner, shared).dispatch(UiAction::FocusPipTab);
        owner.dirty = true;
        owner.window.request_redraw();
        self.bring_to_front(index);
    }

    /// Traite les actions PiP destinées à la fenêtre dédiée.
    /// Retourne `true` si l'action a été entièrement gérée ici.
    pub(super) fn handle_detached_pip_action(&mut self, action: PipAction) -> bool {
        match action {
            PipAction::DragStart(mode) => {
                if let Some(detached) = self.detached_pip.as_mut() {
                    let start_frame = detached_window_frame(&detached.window, detached.frame);
                    detached.frame = start_frame;
                    detached.drag = Some(DetachedPipDragState {
                        mode,
                        start_frame,
                        start_scale: detached.window.scale_factor(),
                        start_cursor: imagine_platform::global_cursor_position(),
                        base_delta: (0.0, 0.0),
                        last_delta: (0.0, 0.0),
                    });
                }
                true
            }
            PipAction::DragMove { dx, dy } => {
                let Some(detached) = self.detached_pip.as_mut() else {
                    return true;
                };
                let Some(drag) = detached.drag.as_mut() else {
                    return true;
                };
                let aspect = self
                    .windows
                    .iter()
                    .find(|w| w.key == detached.owner_key)
                    .map_or(imagine_ui::DEFAULT_PIP_ASPECT, |w| w.ui.pip_aspect);
                let platform = PlatformChrome::current();
                let scale = detached.window.scale_factor();
                let frame = detached_pip_drag_frame(
                    drag,
                    imagine_platform::global_cursor_position(),
                    (dx, dy),
                    aspect,
                    platform,
                    scale,
                );
                detached.frame = frame;
                let (x, y, width, height) = frame_to_os_rect(frame, platform, scale);
                set_window_frame(&detached.window, x, y, width, height);
                if drag.mode != PipDragMode::Move {
                    if let Some(shared) = self.shared.as_mut() {
                        let bounds = local_webview_bounds(frame.width, frame.height);
                        shared
                            .tabs
                            .set_detached_pip_bounds(detached.tab, bounds, &detached.window);
                    }
                }
                true
            }
            PipAction::DragEnd => {
                if let Some(detached) = self.detached_pip.as_mut() {
                    detached.drag = None;
                }
                true
            }
            PipAction::AspectRatio { width, height } => {
                let Some(detached) = self.detached_pip.as_mut() else {
                    return true;
                };
                let Some(owner) = self
                    .windows
                    .iter_mut()
                    .find(|w| w.key == detached.owner_key)
                else {
                    return true;
                };
                let platform = PlatformChrome::current();
                let scale = detached.window.scale_factor();
                let current = detached_window_frame(&detached.window, detached.frame);
                let content = owner.last_frame.as_ref().map(|frame| frame.content_rect);
                if let Some((frame, (min_w, min_h))) = apply_detached_aspect_change(
                    &mut owner.ui,
                    detached.tab,
                    width,
                    height,
                    content,
                    current,
                    platform,
                    scale,
                    &mut detached.drag,
                ) {
                    detached.frame = frame;
                    detached.window.set_min_inner_size(Some(LogicalSize::new(
                        f64::from(min_w),
                        f64::from(min_h),
                    )));
                    let (x, y, os_w, os_h) = frame_to_os_rect(frame, platform, scale);
                    set_window_frame(&detached.window, x, y, os_w, os_h);
                    if let Some(shared) = self.shared.as_mut() {
                        let bounds = local_webview_bounds(frame.width, frame.height);
                        shared
                            .tabs
                            .set_detached_pip_bounds(detached.tab, bounds, &detached.window);
                    }
                }
                true
            }
            PipAction::FocusTab => {
                self.focus_detached_pip_tab();
                true
            }
            PipAction::Close => {
                self.close_detached_pip(true);
                true
            }
            PipAction::Exit => {
                self.close_detached_pip(false);
                true
            }
            PipAction::NextCorner => true,
            PipAction::ToggleDetach | PipAction::Enter | PipAction::Unavailable => false,
        }
    }

    pub(super) fn detached_pip_event(&mut self, event: WindowEvent) {
        match event {
            WindowEvent::Resized(size) => {
                if size.width == 0 || size.height == 0 {
                    return;
                }
                let Some(detached) = self.detached_pip.as_mut() else {
                    return;
                };
                let scale = detached.window.scale_factor();
                let logical = size.to_logical::<f64>(scale);
                detached.frame.width = logical.width as f32;
                detached.frame.height = logical.height as f32;
                let bounds = local_webview_bounds(detached.frame.width, detached.frame.height);
                if let Some(shared) = self.shared.as_mut() {
                    shared
                        .tabs
                        .set_detached_pip_bounds(detached.tab, bounds, &detached.window);
                }
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                // Ne pas diviser l'ancien `inner_size()` par le nouveau `scale_factor` :
                // `WindowEvent::Resized` suit immédiatement avec la vraie nouvelle taille physique.
            }
            WindowEvent::Moved(pos) => {
                let Some(detached) = self.detached_pip.as_mut() else {
                    return;
                };
                if detached.drag.is_none() {
                    let scale = detached.window.scale_factor();
                    let (x, y) = phys_to_screen((pos.x, pos.y), PlatformChrome::current(), scale);
                    detached.frame.x = x;
                    detached.frame.y = y;
                }
            }
            WindowEvent::Focused(false) => {
                if let Some(detached) = self.detached_pip.as_mut() {
                    detached.drag = None;
                }
            }
            WindowEvent::CloseRequested => {
                self.close_detached_pip(true);
            }
            WindowEvent::Destroyed => {
                let Some(detached) = self.detached_pip.take() else {
                    return;
                };
                if let Some(shared) = self.shared.as_mut() {
                    shared.detached_pip = None;
                    if let Some(owner) = self
                        .windows
                        .iter_mut()
                        .find(|w| w.key == detached.owner_key)
                    {
                        if owner.browser.tab(detached.tab).is_some() {
                            WindowContext::new(owner, shared).stop_pip(detached.tab, true);
                        }
                        owner.pip_drag = None;
                        owner.dirty = true;
                        owner.window.request_redraw();
                    }
                    shared.tabs.drop_tab(detached.tab);
                }
                drop(detached);
            }
            _ => {}
        }
    }

    pub(super) fn sync_detached_pip_title(&self) {
        let Some(detached) = self.detached_pip.as_ref() else {
            return;
        };
        let Some(owner) = self.windows.iter().find(|w| w.key == detached.owner_key) else {
            return;
        };
        if let Some(meta) = owner.browser.tab(detached.tab) {
            detached.window.set_title(&pip_window_title(&meta.title));
        }
    }

    /// Vérifie les invariants de cycle de vie entre la fenêtre PiP dédiée, sa WebView et
    /// sa fenêtre navigateur propriétaire.
    pub(super) fn reconcile_detached_pip(&mut self) {
        let Some((owner_key, tab)) = self.detached_pip.as_ref().map(|d| (d.owner_key, d.tab))
        else {
            if let Some(shared) = self.shared.as_mut() {
                shared.detached_pip = None;
            }
            return;
        };
        let Some(shared) = self.shared.as_ref() else {
            self.detached_pip = None;
            return;
        };
        let owner = self.windows.iter().find(|w| w.key == owner_key);
        let owner_exists = owner.is_some();
        let tab_in_owner = owner.is_some_and(|w| w.browser.tab(tab).is_some());
        let has_live_webview = shared.tabs.has_live_webview(tab);
        let pip_active_on_tab = owner.is_some_and(|w| w.ui.pip_tab == Some(tab));
        let tab_visible_in_owner = owner.is_some_and(|w| w.browser.visible_tabs().contains(&tab));
        let blocked_by_owner_mode =
            owner.is_some_and(|w| w.ui.content_fullscreen || w.ui.onboarding.is_some());

        match classify_detached_pip(
            owner_exists,
            tab_in_owner,
            has_live_webview,
            pip_active_on_tab,
            tab_visible_in_owner,
            blocked_by_owner_mode,
        ) {
            DetachedPipReconcile::Keep => {}
            DetachedPipReconcile::DropTabAndClose => {
                let detached = self.detached_pip.take();
                if let Some(shared) = self.shared.as_mut() {
                    shared.detached_pip = None;
                    shared.tabs.drop_tab(tab);
                    if let Some(owner) = self.windows.iter_mut().find(|w| w.key == owner_key) {
                        shared
                            .tabs
                            .stop_pip(&mut owner.browser, &mut owner.ui, tab, false);
                        owner.pip_drag = None;
                        owner.dirty = true;
                        owner.window.request_redraw();
                    }
                }
                drop(detached);
            }
            DetachedPipReconcile::ReparentToOwnerAndClose { clear_overlay } => {
                self.attach_detached_pip(!clear_overlay);
            }
        }
    }

    /// Nettoie la fenêtre PiP dédiée d'une fenêtre navigateur dont les onglets viennent
    /// d'être détruits (`drop_tab` déjà exécuté).
    pub(super) fn drop_detached_pip_for_window(&mut self, owner_key: u32) {
        if self
            .detached_pip
            .as_ref()
            .is_some_and(|d| d.owner_key == owner_key)
        {
            if let Some(shared) = self.shared.as_mut() {
                shared.detached_pip = None;
            }
            self.detached_pip = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconcile_keeps_only_valid_background_detached_pip_and_protects_lifecycle_invariants() {
        // Cas nominal : propriétaire présent, onglet présent, WebView vivante, PiP actif,
        // onglet en arrière-plan et ni plein écran ni onboarding.
        assert_eq!(
            classify_detached_pip(true, true, true, true, false, false),
            DetachedPipReconcile::Keep
        );

        // Fermeture de l'onglet, fermeture du propriétaire ou crash/destruction de la WebView :
        // toujours drop_tab avant de fermer la fenêtre PiP.
        assert_eq!(
            classify_detached_pip(true, false, true, true, false, false),
            DetachedPipReconcile::DropTabAndClose
        );
        assert_eq!(
            classify_detached_pip(false, false, true, false, false, false),
            DetachedPipReconcile::DropTabAndClose
        );
        assert_eq!(
            classify_detached_pip(true, true, false, true, false, false),
            DetachedPipReconcile::DropTabAndClose
        );

        // L'onglet redevient visible (clic onglet ou Split View) : reparenter au propriétaire
        // et retirer l'overlay avant de détruire la fenêtre PiP.
        assert_eq!(
            classify_detached_pip(true, true, true, true, true, false),
            DetachedPipReconcile::ReparentToOwnerAndClose {
                clear_overlay: true
            }
        );

        // PiP arrêté (stop_pip / Alt+P / navigation / remplacement par un autre onglet) :
        // l'onglet survit, on reparente avant de détruire la fenêtre PiP.
        assert_eq!(
            classify_detached_pip(true, true, true, false, false, false),
            DetachedPipReconcile::ReparentToOwnerAndClose {
                clear_overlay: true
            }
        );

        // Plein écran contenu ou onboarding dans la fenêtre propriétaire :
        // reparenter avant de détruire la fenêtre PiP.
        assert_eq!(
            classify_detached_pip(true, true, true, true, false, true),
            DetachedPipReconcile::ReparentToOwnerAndClose {
                clear_overlay: true
            }
        );
    }

    #[test]
    fn detached_aspect_change_recenters_window_updates_min_size_and_reanchors_active_drag() {
        let source = TabId(7);
        let other = TabId(8);
        let mut ui = UiState {
            pip_tab: Some(source),
            ..UiState::default()
        };
        let current = DetachedPipFrame {
            x: 200.0,
            y: 120.0,
            width: 480.0,
            height: 270.0,
        };
        let mut drag = Some(DetachedPipDragState {
            mode: PipDragMode::SouthEast,
            start_frame: current,
            start_scale: 2.0,
            start_cursor: Some((500.0, 300.0)),
            base_delta: (0.0, 0.0),
            last_delta: (24.0, 12.0),
        });

        // Ignoré pour un autre onglet.
        assert!(apply_detached_aspect_change(
            &mut ui,
            other,
            1080,
            1920,
            None,
            current,
            PlatformChrome::MacOs,
            2.0,
            &mut drag,
        )
        .is_none());
        assert_eq!(ui.pip_aspect, imagine_ui::DEFAULT_PIP_ASPECT);

        // Passage en vidéo verticale 9:16 : recentre, met à jour min_size et réancre le drag.
        let (frame, min_size) = apply_detached_aspect_change(
            &mut ui,
            source,
            1080,
            1920,
            None,
            current,
            PlatformChrome::MacOs,
            2.0,
            &mut drag,
        )
        .expect("le ratio doit changer");
        assert!((ui.pip_aspect - 9.0 / 16.0).abs() < 0.001);
        assert!((frame.width / frame.height - 9.0 / 16.0).abs() < 0.001);
        assert_eq!(min_size, imagine_ui::detached_pip_min_size(ui.pip_aspect));
        let old_center = (
            current.x + f64::from(current.width) * 0.5,
            current.y + f64::from(current.height) * 0.5,
        );
        let new_center = (
            frame.x + f64::from(frame.width) * 0.5,
            frame.y + f64::from(frame.height) * 0.5,
        );
        assert!((old_center.0 - new_center.0).abs() < 0.5);
        assert!((old_center.1 - new_center.1).abs() < 0.5);

        let updated_drag = drag.unwrap();
        assert_eq!(updated_drag.start_frame, frame);
        assert_eq!(updated_drag.base_delta, (24.0, 12.0));

        // Un second appel au même ratio est sans effet.
        assert!(apply_detached_aspect_change(
            &mut ui,
            source,
            2160,
            3840,
            None,
            frame,
            PlatformChrome::MacOs,
            2.0,
            &mut drag,
        )
        .is_none());
    }

    #[test]
    fn windows_mixed_dpi_detach_and_drag_crossing_boundary_never_jump() {
        // Configuration multi-écrans Windows :
        // - Écran principal : 1920x1080 @ 100 % (scale = 1.0, x in [0, 1920))
        // - Écran secondaire : à droite @ 150 % (scale = 1.5, x >= 1920)
        let aspect = 16.0 / 9.0;

        // 1) Détachement sur l'écran secondaire 150 % :
        //    fenêtre navigateur à (2070, 90) en pixels physiques, PiP intégré à (600, 400, 384, 216) logiques.
        let inline = Rect {
            x: 600.0,
            y: 400.0,
            width: 384.0,
            height: 216.0,
        };
        let initial = detached_pip_initial_frame(
            Some((2070, 90)),
            1.5,
            inline,
            aspect,
            PlatformChrome::Windows,
        );
        assert!((initial.x - (2070.0 + 600.0 * 1.5)).abs() < 1e-6);
        assert!((initial.y - (90.0 + 400.0 * 1.5)).abs() < 1e-6);
        assert!((initial.width - 384.0).abs() < 1e-3);
        assert!((initial.height - 216.0).abs() < 1e-3);
        let (os_x, os_y, os_w, os_h) = frame_to_os_rect(initial, PlatformChrome::Windows, 1.5);
        assert!((os_x - 2970.0).abs() < 1e-6);
        assert!((os_y - 690.0).abs() < 1e-6);
        assert!((os_w - 576.0).abs() < 1e-3);
        assert!((os_h - 324.0).abs() < 1e-3);

        // 2) Déplacement libre (Move) traversant la frontière DPI 1.0 -> 1.5 (x = 1920) :
        //    aucun saut de position physique quand le scale_factor de la fenêtre bascule à 1.5.
        let start_on_primary = DetachedPipFrame {
            x: 1700.0,
            y: 200.0,
            width: 384.0,
            height: 216.0,
        };
        let mut move_drag = DetachedPipDragState {
            mode: PipDragMode::Move,
            start_frame: start_on_primary,
            start_scale: 1.0,
            start_cursor: Some((1800.0, 250.0)),
            base_delta: (0.0, 0.0),
            last_delta: (0.0, 0.0),
        };
        let before_dpi_flip = detached_pip_drag_frame(
            &mut move_drag,
            Some((2100.0, 290.0)),
            (0.0, 0.0),
            aspect,
            PlatformChrome::Windows,
            1.0,
        );
        let after_dpi_flip = detached_pip_drag_frame(
            &mut move_drag,
            Some((2100.0, 290.0)),
            (0.0, 0.0),
            aspect,
            PlatformChrome::Windows,
            1.5,
        );
        assert!((before_dpi_flip.x - 2000.0).abs() < 1e-6);
        assert!((before_dpi_flip.y - 240.0).abs() < 1e-6);
        assert_eq!(before_dpi_flip.x, after_dpi_flip.x);
        assert_eq!(before_dpi_flip.y, after_dpi_flip.y);
        // La taille physique suit le nouveau DPI (384*1.5 = 576, 216*1.5 = 324) sans déplacer le coin haut-gauche.
        let (x_150, y_150, w_150, h_150) =
            frame_to_os_rect(after_dpi_flip, PlatformChrome::Windows, 1.5);
        assert!((x_150 - 2000.0).abs() < 1e-6);
        assert!((y_150 - 240.0).abs() < 1e-6);
        assert!((w_150 - 576.0).abs() < 1e-3);
        assert!((h_150 - 324.0).abs() < 1e-3);

        // 3) Redimensionnement NorthWest sur l'écran 150 % : le coin bas-droite physique reste strictement fixe.
        let mut nw_drag = DetachedPipDragState {
            mode: PipDragMode::NorthWest,
            start_frame: initial,
            start_scale: 1.5,
            start_cursor: Some((2970.0, 690.0)),
            base_delta: (0.0, 0.0),
            last_delta: (0.0, 0.0),
        };
        // -150 px physiques en X et -84.375 px en Y = (-100, -56.25) DIP le long de la diagonale 16:9 (+100 DIP de largeur).
        let resized = detached_pip_drag_frame(
            &mut nw_drag,
            Some((2820.0, 605.625)),
            (0.0, 0.0),
            aspect,
            PlatformChrome::Windows,
            1.5,
        );
        let (rx, ry, rw, rh) = frame_to_os_rect(resized, PlatformChrome::Windows, 1.5);
        assert!(
            ((rx + rw) - (os_x + os_w)).abs() < 1e-2,
            "bord droit physique invariant en NorthWest"
        );
        assert!(
            ((ry + rh) - (os_y + os_h)).abs() < 1e-2,
            "bord inférieur physique invariant en NorthWest"
        );
        assert!((resized.width - 484.0).abs() < 1e-2);

        // 4) Changement de ratio 16:9 -> 9:16 sur l'écran 150 % : centre physique invariant.
        let mut ui = UiState {
            pip_tab: Some(TabId(42)),
            ..UiState::default()
        };
        let mut no_drag = None;
        let (portrait, _) = apply_detached_aspect_change(
            &mut ui,
            TabId(42),
            1080,
            1920,
            None,
            initial,
            PlatformChrome::Windows,
            1.5,
            &mut no_drag,
        )
        .expect("ratio mis à jour");
        let (px, py, pw, ph) = frame_to_os_rect(portrait, PlatformChrome::Windows, 1.5);
        assert!(((px + pw * 0.5) - (os_x + os_w * 0.5)).abs() < 0.5);
        assert!(((py + ph * 0.5) - (os_y + os_h * 0.5)).abs() < 0.5);
    }

    #[test]
    fn pip_window_title_prefixes_non_empty_tab_titles_and_falls_back_cleanly() {
        assert_eq!(pip_window_title(""), "Imagine — Vidéo");
        assert_eq!(pip_window_title("   \t\n "), "Imagine — Vidéo");
        assert_eq!(
            pip_window_title("  Conférence Rust 2026  "),
            "Imagine — Conférence Rust 2026"
        );
    }
}
